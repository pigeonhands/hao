//! Peephole cleanup that erases the debris the other passes leave behind:
//! constant arithmetic folded to a single load (obfuscated numeric constants,
//! and the `ldc; ldc; op` an inliner leaves), stores to locals nothing reads any
//! more (e.g. a ConfuserEx state local after its dispatcher is gone), and pure
//! pushes that are immediately discarded (the `ldc; pop` of branch resolution and
//! argument discarding).
//!
//! All three are value-level and local to a block, so they never touch
//! control-flow edges, and a block has no internal branch targets — the block
//! model keeps branches correct across the edits.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use crate::engine::blocks::{Blocks, FIXPOINT_ROUND_LIMIT};
use crate::engine::emul::Emulator;
use crate::engine::value::Value;

/// Runs the cleanup peepholes to a fixpoint. Returns whether anything changed.
pub fn cleanup(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    let mut rounds = 0;
    loop {
        if rounds == FIXPOINT_ROUND_LIMIT {
            blocks.note_round_limit("cleanup");
            break;
        }
        rounds += 1;
        let folded = fold_constants(blocks);
        let stores = demote_dead_stores(blocks);
        // Faint-local elimination catches a self-referential dead local (a
        // flattening state register) that `demote_dead_stores` cannot — its stores
        // feed only its own reads. Demoting them to `pop` exposes the orphaned pure
        // producers that `remove_dead_pure_values` then deletes.
        let faint = crate::engine::faint::remove_faint_locals(blocks);
        let pairs = remove_dead_pure_values(blocks);
        if folded || stores || faint || pairs {
            changed = true;
        } else {
            break;
        }
    }
    changed
}

/// Folds adjacent constant arithmetic within each block: `<const>; <const>; binop`
/// and `<const>; unop` collapse to the single load of their result (integers
/// only — folding floats would blur the `r4`/`r8` distinction). Applied to a
/// fixpoint by [`cleanup`], this reduces whole constant expression trees.
fn fold_constants(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    for block in &mut blocks.blocks {
        let code = &mut block.instructions;
        let mut i = 0;
        while i < code.len() {
            // binary: const, const, op
            if i + 2 < code.len()
                && is_const_load(code[i].opcode)
                && is_const_load(code[i + 1].opcode)
                && is_foldable_binary(code[i + 2].opcode)
            {
                if let Some(folded) = eval_fold(&code[i..=i + 2]) {
                    code.splice(i..=i + 2, [folded]);
                    changed = true;
                    i = i.saturating_sub(1);
                    continue;
                }
            }
            // unary: const, op
            if i + 1 < code.len()
                && is_const_load(code[i].opcode)
                && is_foldable_unary(code[i + 1].opcode)
            {
                if let Some(folded) = eval_fold(&code[i..=i + 1]) {
                    code.splice(i..=i + 1, [folded]);
                    changed = true;
                    i = i.saturating_sub(1);
                    continue;
                }
            }
            i += 1;
        }
    }
    changed
}

/// Emulates a short constant window and returns the single load of its integer
/// result, if known. Restricted to integer results so floats keep their width.
fn eval_fold(window: &[Instruction]) -> Option<Instruction> {
    let mut e = Emulator::new(0, 0);
    for insn in window {
        e.emulate(insn);
    }
    match e.peek() {
        v @ (Value::I32(_) | Value::I64(_)) => v.load_instruction(),
        _ => None,
    }
}

/// Whether `op` pushes a statically-known constant (an `ldc`/`ldstr`/`ldnull`,
/// not an `ldarg`/`ldloc` whose value is unknown).
fn is_const_load(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldnull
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
    )
}

fn is_foldable_binary(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Add | Sub
            | Mul
            | Div
            | Div_Un
            | Rem
            | Rem_Un
            | And
            | Or
            | Xor
            | Shl
            | Shr
            | Shr_Un
            | Ceq
            | Cgt
            | Cgt_Un
            | Clt
            | Clt_Un
    )
}

fn is_foldable_unary(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Neg | Not | Conv_I1 | Conv_U1 | Conv_I2 | Conv_U2 | Conv_I4 | Conv_U4 | Conv_I8 | Conv_U8
    )
}

/// Replaces `stloc N` with `pop` whenever local `N` is never loaded anywhere in
/// the method (so the store is dead but the value on the stack must still be
/// discarded). A following [`remove_push_pop`] then drops the producer too.
///
/// A **pinned** local (a `fixed`-statement pointer, `TypeSig::Pinned`) is skipped
/// even when never loaded: its store is what keeps the pointed-at object from
/// being relocated by the GC, so demoting it to `pop` could let the object move
/// mid-access.
fn demote_dead_stores(blocks: &mut Blocks) -> bool {
    let live = loaded_locals(blocks);
    // Pinned locals keep the GC from moving the object they point at, so their
    // stores are never dead even if the local is never read back.
    let pinned: Vec<bool> = blocks
        .locals
        .iter()
        .map(|t| matches!(t, TypeSig::Pinned(_)))
        .collect();
    let mut changed = false;
    for block in &mut blocks.blocks {
        for insn in &mut block.instructions {
            if let Some(local) = stored_local(insn) {
                if !live.contains(&local) && !pinned.get(local as usize).copied().unwrap_or(false) {
                    *insn = Instruction::simple(OpCode::Pop);
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Removes a `pop` together with the maximal *pure* computation that produces the
/// value it discards: walking back from the `pop`, the longest run of
/// side-effect-free, non-throwing instructions that nets exactly one value and
/// consumes nothing from below is dead, so the whole `<pure expr>; pop` is
/// deleted. This erases the dead spill computations left when
/// [`simplify_expr`](crate::engine::simplify_expr) forwards a single-def temp and
/// [`demote_dead_stores`] turns its now-unread `stloc` into a `pop`; a bare
/// `ldc; pop` is just the length-1 case.
fn remove_dead_pure_values(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    for block in &mut blocks.blocks {
        let code = &mut block.instructions;
        let mut i = 0;
        while i < code.len() {
            if code[i].opcode == OpCode::Pop {
                if let Some(start) = pure_producer_start(code, i) {
                    code.drain(start..=i);
                    changed = true;
                    // Re-scan from just before the removed window in case it
                    // exposed a newly-dead producer/pop.
                    i = start.saturating_sub(1);
                    continue;
                }
            }
            i += 1;
        }
    }
    changed
}

/// The start index of the maximal self-contained pure window ending at the value
/// the `pop` at `pop_idx` discards, or `None` if that value is not produced by a
/// pure window wholly inside the block (so removing it would be unsound).
fn pure_producer_start(code: &[Instruction], pop_idx: usize) -> Option<usize> {
    let mut need: usize = 1; // the pop consumes one value
    let mut j = pop_idx;
    while j > 0 {
        j -= 1;
        let (consumed, produced) = pure_delta(code[j].opcode)?;
        if produced > need {
            // This instruction leaves a value the window does not consume (it is
            // used after the pop), so the producer is not self-contained.
            return None;
        }
        need = need - produced + consumed;
        if need == 0 {
            return Some(j);
        }
    }
    None
}

/// The `(consumed, produced)` stack effect of an opcode that is side-effect-free
/// and cannot throw — so a dead one is safe to delete. `None` for everything else
/// (calls, stores, loads through pointers, branches, `div`/`rem`, the `.ovf`
/// forms, …), which bounds the pure window.
fn pure_delta(op: OpCode) -> Option<(usize, usize)> {
    use OpCode::*;
    Some(match op {
        // Loads and constants: push one, consume nothing.
        Ldnull | Ldc_I4_M1 | Ldc_I4_0 | Ldc_I4_1 | Ldc_I4_2 | Ldc_I4_3 | Ldc_I4_4 | Ldc_I4_5
        | Ldc_I4_6 | Ldc_I4_7 | Ldc_I4_8 | Ldc_I4_S | Ldc_I4 | Ldc_I8 | Ldc_R4 | Ldc_R8 | Ldstr
        | Ldarg_0 | Ldarg_1 | Ldarg_2 | Ldarg_3 | Ldarg | Ldarg_S | Ldarga | Ldarga_S | Ldloc_0
        | Ldloc_1 | Ldloc_2 | Ldloc_3 | Ldloc | Ldloc_S | Ldloca | Ldloca_S => (0, 1),
        // `dup` reads the top value (so it needs one below) and leaves two.
        Dup => (1, 2),
        // Non-throwing unary operators.
        Neg | Not | Conv_I1 | Conv_I2 | Conv_I4 | Conv_I8 | Conv_U1 | Conv_U2 | Conv_U4
        | Conv_U8 | Conv_R4 | Conv_R8 | Conv_R_Un | Conv_I | Conv_U => (1, 1),
        // Non-throwing binary operators (division/remainder can throw, so excluded).
        Add | Sub | Mul | And | Or | Xor | Shl | Shr | Shr_Un => (2, 1),
        _ => return None,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn folds_constant_arithmetic() {
        // ldc 20; ldc 22; add; ret  ->  ldc 42; ret
        let body = Emitter::build(|e| {
            e.ldc_i4(20);
            e.ldc_i4(22);
            e.op(OpCode::Add);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(cleanup(&mut blocks));
        let out = blocks.to_body();
        assert!(out
            .instructions
            .iter()
            .any(|i| i.operand == Operand::Int32(42)));
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Add));
    }

    #[test]
    fn folds_nested_expression_to_fixpoint() {
        // (2 * 3) + 4 == 10, folded across iterations
        let body = Emitter::build(|e| {
            e.ldc_i4(2);
            e.ldc_i4(3);
            e.op(OpCode::Mul);
            e.ldc_i4(4);
            e.op(OpCode::Add);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(cleanup(&mut blocks));
        let out = blocks.to_body();
        assert!(out
            .instructions
            .iter()
            .any(|i| i.operand == Operand::Int32(10)));
        assert!(!out
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Add | OpCode::Mul)));
    }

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
    fn keeps_store_to_pinned_dead_local() {
        // A pinned local (a `fixed` pointer) is stored but never loaded. Demoting
        // the store to `pop` would unpin the object and let the GC relocate it
        // mid-access, so the store must survive.
        let body = Emitter::build(|e| {
            let pinned = e.declare_local(TypeSig::Pinned(Box::new(TypeSig::OBJECT)));
            e.ldnull();
            e.stloc(pinned);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        // Nothing is safely removable: the pinned store stays.
        assert!(!cleanup(&mut blocks));
        let out = blocks.to_body();
        assert!(out
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Stloc_0 | OpCode::Stloc | OpCode::Stloc_S)));
        // And it is not rewritten to a bare `pop`.
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Pop));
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
