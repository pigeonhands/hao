//! Stage 1: expands macro opcodes into their general forms, so later stages
//! see one opcode per operation:
//! `ldarg.0` → `ldarg 0`, `ldc.i4.s 5` → `ldc.i4 5`, `br.s` → `br`.
//!
//! The instruction count is unchanged, so labels stay valid.

use crate::dotnet::il::Instruction;

/// Every instruction in its general form ([`Instruction::simplify_macro`]).
pub(crate) fn normalize(instructions: &[Instruction]) -> Vec<Instruction> {
    let mut normalized = instructions.to_vec();
    normalized.iter_mut().for_each(Instruction::simplify_macro);
    normalized
}
