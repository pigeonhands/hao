//! Stage 1: expands macro opcodes into their canonical forms (dnlib's
//! `SimplifyMacros`), so later stages see one opcode per operation:
//! `ldarg.0` → `ldarg 0`, `ldc.i4.s 5` → `ldc.i4 5`, `br.s` → `br`.
//!
//! The instruction count is unchanged, so labels stay valid.

use crate::dotnet::il::{Instruction, OpCode, Operand};

/// The canonical form of one instruction.
pub(crate) fn normalize_one(insn: &Instruction) -> Instruction {
    use OpCode::*;
    let (opcode, operand) = match insn.opcode {
        Ldarg_0 => (Ldarg, Operand::Arg(0)),
        Ldarg_1 => (Ldarg, Operand::Arg(1)),
        Ldarg_2 => (Ldarg, Operand::Arg(2)),
        Ldarg_3 => (Ldarg, Operand::Arg(3)),
        Ldloc_0 => (Ldloc, Operand::Local(0)),
        Ldloc_1 => (Ldloc, Operand::Local(1)),
        Ldloc_2 => (Ldloc, Operand::Local(2)),
        Ldloc_3 => (Ldloc, Operand::Local(3)),
        Stloc_0 => (Stloc, Operand::Local(0)),
        Stloc_1 => (Stloc, Operand::Local(1)),
        Stloc_2 => (Stloc, Operand::Local(2)),
        Stloc_3 => (Stloc, Operand::Local(3)),
        Ldarg_S => (Ldarg, insn.operand.clone()),
        Ldarga_S => (Ldarga, insn.operand.clone()),
        Starg_S => (Starg, insn.operand.clone()),
        Ldloc_S => (Ldloc, insn.operand.clone()),
        Ldloca_S => (Ldloca, insn.operand.clone()),
        Stloc_S => (Stloc, insn.operand.clone()),
        Ldc_I4_M1 => (Ldc_I4, Operand::Int32(-1)),
        Ldc_I4_0 => (Ldc_I4, Operand::Int32(0)),
        Ldc_I4_1 => (Ldc_I4, Operand::Int32(1)),
        Ldc_I4_2 => (Ldc_I4, Operand::Int32(2)),
        Ldc_I4_3 => (Ldc_I4, Operand::Int32(3)),
        Ldc_I4_4 => (Ldc_I4, Operand::Int32(4)),
        Ldc_I4_5 => (Ldc_I4, Operand::Int32(5)),
        Ldc_I4_6 => (Ldc_I4, Operand::Int32(6)),
        Ldc_I4_7 => (Ldc_I4, Operand::Int32(7)),
        Ldc_I4_8 => (Ldc_I4, Operand::Int32(8)),
        Ldc_I4_S => (Ldc_I4, insn.operand.clone()),
        op => match op.long_branch() {
            Some(long) => (long, insn.operand.clone()),
            None => (op, insn.operand.clone()),
        },
    };
    Instruction::new(opcode, operand)
}

/// Every instruction in its canonical form.
pub(crate) fn normalize(instructions: &[Instruction]) -> Vec<Instruction> {
    instructions.iter().map(normalize_one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::Label;

    #[test]
    fn expands_macros() {
        let code = [
            Instruction::ldarg(0),
            Instruction::ldarg(7),
            Instruction::ldloc(2),
            Instruction::stloc(300),
            Instruction::ldc_i4(-1),
            Instruction::ldc_i4(100),
            Instruction::new(OpCode::Br_S, Operand::Target(Label(0))),
            Instruction::simple(OpCode::Add),
        ];
        let out = normalize(&code);
        let expected = [
            (OpCode::Ldarg, Operand::Arg(0)),
            (OpCode::Ldarg, Operand::Arg(7)),
            (OpCode::Ldloc, Operand::Local(2)),
            (OpCode::Stloc, Operand::Local(300)),
            (OpCode::Ldc_I4, Operand::Int32(-1)),
            (OpCode::Ldc_I4, Operand::Int32(100)),
            (OpCode::Br, Operand::Target(Label(0))),
            (OpCode::Add, Operand::None),
        ];
        assert_eq!(out.len(), expected.len());
        for (insn, (op, operand)) in out.iter().zip(expected) {
            assert_eq!(insn.opcode, op);
            assert_eq!(insn.operand, operand);
        }
    }
}
