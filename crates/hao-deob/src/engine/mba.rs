//! Reverse of hao-obf's MBA substitution: a reverse-codebook peephole that folds
//! the exact mixed Boolean-arithmetic identities hao-obf emits back to the
//! primitive operation. Every rewrite is an algebraic identity over mod 2ⁿ, so it
//! is sound even on code that merely matches the shape (no obfuscator needed).
//!
//! ```text
//!   La Lb xor La Lb and ldc.2 mul add   ->  La Lb add      ((a^b)+2(a&b) = a+b)
//!   La Lb and La Lb xor add             ->  La Lb or       ((a&b)+(a^b)  = a|b)
//!   La Lb or  La Lb xor sub             ->  La Lb and      ((a|b)-(a^b)  = a&b)
//!   La Lb or  La Lb and sub             ->  La Lb xor      ((a|b)-(a&b)  = a^b)
//!   not add ldc.1 add                   ->  sub            (a + ~b + 1   = a - b)
//! ```
//!
//! Runs on the block graph (block-internal, so branch targets are unaffected);
//! once it exposes `const const op`, the constant folder finishes the job.

use hao::dotnet::il::{Const, Instruction, OpCode};

use crate::engine::blocks::Blocks;

/// Folds the MBA identities to a fixpoint over `blocks`. Returns whether anything
/// changed.
pub fn simplify(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    for block in &mut blocks.blocks {
        let code = &mut block.instructions;
        let mut i = 0;
        while i < code.len() {
            if let Some((width, replacement)) = match_template(&code[i..]) {
                code.splice(i..i + width, replacement);
                changed = true;
                // Re-check at `i`: the collapsed form may be part of a larger one.
                continue;
            }
            i += 1;
        }
    }
    changed
}

/// If a window starts with one of hao-obf's MBA expansions, returns how many
/// instructions it spans and what they collapse to.
fn match_template(w: &[Instruction]) -> Option<(usize, Vec<Instruction>)> {
    use OpCode::*;
    let s = Instruction::simple;

    // (a ^ b) + 2*(a & b) = a + b
    if w.len() >= 9
        && same_pure_load(&w[0], &w[3])
        && same_pure_load(&w[1], &w[4])
        && w[2].opcode == Xor
        && w[5].opcode == And
        && is_ldc(&w[6], 2)
        && w[7].opcode == Mul
        && w[8].opcode == Add
    {
        return Some((9, vec![w[0].clone(), w[1].clone(), s(Add)]));
    }
    // (a & b) + (a ^ b) = a | b
    if match_pair(w, And, Xor, Add) {
        return Some((7, vec![w[0].clone(), w[1].clone(), s(Or)]));
    }
    // (a | b) - (a ^ b) = a & b
    if match_pair(w, Or, Xor, Sub) {
        return Some((7, vec![w[0].clone(), w[1].clone(), s(And)]));
    }
    // (a | b) - (a & b) = a ^ b
    if match_pair(w, Or, And, Sub) {
        return Some((7, vec![w[0].clone(), w[1].clone(), s(Xor)]));
    }
    // a + ~b + 1 = a - b
    if w.len() >= 4
        && w[0].opcode == Not
        && w[1].opcode == Add
        && is_ldc(&w[2], 1)
        && w[3].opcode == Add
    {
        return Some((4, vec![s(Sub)]));
    }
    None
}

/// Matches `La Lb <op1> La Lb <op2> <op3>` (the shape shared by the or/and/xor
/// expansions), with the two operand loads equal and pure.
fn match_pair(w: &[Instruction], op1: OpCode, op2: OpCode, op3: OpCode) -> bool {
    w.len() >= 7
        && same_pure_load(&w[0], &w[3])
        && same_pure_load(&w[1], &w[4])
        && w[2].opcode == op1
        && w[5].opcode == op2
        && w[6].opcode == op3
}

/// Whether `x` and `y` are the same pure value load (so one is a faithful
/// re-emission of the other).
fn same_pure_load(x: &Instruction, y: &Instruction) -> bool {
    is_pure_load(x.opcode) && x == y
}

fn is_ldc(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// Whether `op` is a side-effect-free, idempotent value load.
fn is_pure_load(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldarg_0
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
            | Ldc_I4
            | Ldc_I4_S
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_M1
    )
}
