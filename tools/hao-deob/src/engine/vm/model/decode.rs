//! Decoding a bytecode stream with a recovered opcode model.

use super::*;
use crate::engine::vm::isa::{
    read_i32, read_i64, read_u16, read_u32, read_u8, IsaError, OperandCipher, TagPermutation,
    VmInstr,
};

/// Decodes a whole bytecode stream using the **recovered** opcode model: each
/// tag byte is mapped back through the per-build permutation to a canonical
/// index, then to the handler [`Semantic`] recovered for that index, which drives
/// the operand read. This replaces the hardcoded canonical→semantics assumption —
/// a VM that numbers its opcodes differently decodes correctly as long as its
/// handlers were recognized.
pub(crate) fn decode_all(
    bytes: &[u8],
    perm: &TagPermutation,
    cipher: &OperandCipher,
    model: &RecoveredModel,
) -> std::result::Result<Vec<(u32, VmInstr)>, IsaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let at = pos as u32;
        let tag = read_u8(bytes, &mut pos)?;
        let canonical = perm.canonical(tag).ok_or(IsaError::BadTag(tag))?;
        let semantic = model
            .semantics
            .get(canonical as usize)
            .copied()
            .ok_or(IsaError::BadTag(tag))?;
        out.push((at, decode_instr(semantic, bytes, &mut pos, cipher)?));
    }
    Ok(out)
}

/// Reads one instruction's operands per its recovered [`Semantic`] and builds the
/// [`VmInstr`]. The operand layout follows from the semantic: load-constants read
/// an immediate, slot/field/string ops a `u16` table index, branches a `u32`
/// target, `switch` a count+table, `call` a `u16`+two raw bytes; everything else
/// is operand-free. Each ciphered field is un-XORed through `cipher`.
fn decode_instr(
    sem: Semantic,
    bytes: &[u8],
    pos: &mut usize,
    cipher: &OperandCipher,
) -> std::result::Result<VmInstr, IsaError> {
    use Semantic as S;
    let u16 = |p: &mut usize| Ok::<u16, IsaError>(cipher.u16(read_u16(bytes, p)?));
    let u32t = |p: &mut usize| Ok::<u32, IsaError>(cipher.u32(read_u32(bytes, p)?));
    Ok(match sem {
        S::Nop => VmInstr::Nop,
        S::Pop => VmInstr::Pop,
        S::Dup => VmInstr::Dup,
        S::LdNull => VmInstr::LdNull,
        S::LdcI4 => VmInstr::LdcI4(cipher.i32(read_i32(bytes, pos)?)),
        S::LdcI8 => VmInstr::LdcI8(cipher.i64(read_i64(bytes, pos)?)),
        S::LdcR4 => VmInstr::LdcR4(f32::from_bits(cipher.i32(read_i32(bytes, pos)?) as u32)),
        S::LdcR8 => VmInstr::LdcR8(f64::from_bits(cipher.i64(read_i64(bytes, pos)?) as u64)),
        S::Ldarg => VmInstr::Ldarg(u16(pos)?),
        S::Starg => VmInstr::Starg(u16(pos)?),
        S::Ldloc => VmInstr::Ldloc(u16(pos)?),
        S::Stloc => VmInstr::Stloc(u16(pos)?),
        S::Add => VmInstr::Add,
        S::Sub => VmInstr::Sub,
        S::Mul => VmInstr::Mul,
        S::Div => VmInstr::Div,
        S::DivUn => VmInstr::DivUn,
        S::Rem => VmInstr::Rem,
        S::RemUn => VmInstr::RemUn,
        S::And => VmInstr::And,
        S::Or => VmInstr::Or,
        S::Xor => VmInstr::Xor,
        S::Shl => VmInstr::Shl,
        S::Shr => VmInstr::Shr,
        S::ShrUn => VmInstr::ShrUn,
        S::Neg => VmInstr::Neg,
        S::Not => VmInstr::Not,
        S::ConvI4 => VmInstr::ConvI4,
        S::ConvI8 => VmInstr::ConvI8,
        S::ConvU4 => VmInstr::ConvU4,
        S::ConvU8 => VmInstr::ConvU8,
        S::ConvU1 => VmInstr::ConvU1,
        S::ConvU2 => VmInstr::ConvU2,
        S::ConvR4 => VmInstr::ConvR4,
        S::ConvR8 => VmInstr::ConvR8,
        S::ConvRUn => VmInstr::ConvRUn,
        S::Ceq => VmInstr::Ceq,
        S::Cgt => VmInstr::Cgt,
        S::CgtUn => VmInstr::CgtUn,
        S::Clt => VmInstr::Clt,
        S::CltUn => VmInstr::CltUn,
        S::Br => VmInstr::Br(u32t(pos)?),
        S::Brtrue => VmInstr::Brtrue(u32t(pos)?),
        S::Brfalse => VmInstr::Brfalse(u32t(pos)?),
        S::Beq => VmInstr::Beq(u32t(pos)?),
        S::BneUn => VmInstr::BneUn(u32t(pos)?),
        S::Bge => VmInstr::Bge(u32t(pos)?),
        S::BgeUn => VmInstr::BgeUn(u32t(pos)?),
        S::Bgt => VmInstr::Bgt(u32t(pos)?),
        S::BgtUn => VmInstr::BgtUn(u32t(pos)?),
        S::Ble => VmInstr::Ble(u32t(pos)?),
        S::BleUn => VmInstr::BleUn(u32t(pos)?),
        S::Blt => VmInstr::Blt(u32t(pos)?),
        S::BltUn => VmInstr::BltUn(u32t(pos)?),
        S::Switch => {
            let count = u32t(pos)? as usize;
            // A deciphered count that can't fit in the remaining bytes is a
            // mis-recovered key; fail closed before trusting it for allocation.
            if count > bytes.len().saturating_sub(*pos) / 4 {
                return Err(IsaError::Truncated);
            }
            let mut targets = Vec::with_capacity(count);
            for _ in 0..count {
                targets.push(u32t(pos)?);
            }
            VmInstr::Switch(targets)
        }
        S::Call => {
            let method = u16(pos)?;
            // argc/flags are raw bytes (not operand-ciphered).
            let argc = read_u8(bytes, pos)?;
            let flags = read_u8(bytes, pos)?;
            VmInstr::Call {
                method,
                argc,
                flags,
            }
        }
        S::Ldfld => VmInstr::Ldfld(u16(pos)?),
        S::Ldsfld => VmInstr::Ldsfld(u16(pos)?),
        S::Stsfld => VmInstr::Stsfld(u16(pos)?),
        S::Stfld => VmInstr::Stfld(u16(pos)?),
        S::Ldstr => VmInstr::Ldstr(u16(pos)?),
        S::Ret => VmInstr::Ret,
        // Never reached: the devirtualizer gates on `is_complete`, so an unknown
        // handler leaves the whole VM virtualized before decode runs.
        S::Unknown => return Err(IsaError::Truncated),
    })
}
