//! Byte encoding and decoding of [`VmInstr`] streams.

use super::{tag, IsaError, OperandCipher, TagPermutation, VmInstr};

impl VmInstr {
    /// The number of bytes [`encode`](Self::encode) appends for this
    /// instruction. Depends only on the instruction's shape, not on any branch
    /// target's value, so offsets can be computed before targets are resolved.
    pub fn encoded_len(&self) -> usize {
        match self {
            VmInstr::LdcI4(_) | VmInstr::LdcR4(_) => 1 + 4,
            VmInstr::LdcI8(_) | VmInstr::LdcR8(_) => 1 + 8,
            VmInstr::Ldarg(_) | VmInstr::Starg(_) | VmInstr::Ldloc(_) | VmInstr::Stloc(_) => 1 + 2,
            VmInstr::Br(_)
            | VmInstr::Brtrue(_)
            | VmInstr::Brfalse(_)
            | VmInstr::Beq(_)
            | VmInstr::BneUn(_)
            | VmInstr::Bge(_)
            | VmInstr::BgeUn(_)
            | VmInstr::Bgt(_)
            | VmInstr::BgtUn(_)
            | VmInstr::Ble(_)
            | VmInstr::BleUn(_)
            | VmInstr::Blt(_)
            | VmInstr::BltUn(_) => 1 + 4,
            VmInstr::Switch(targets) => 1 + 4 + targets.len() * 4,
            VmInstr::Call { .. } => 1 + 2 + 1 + 1,
            VmInstr::Ldfld(_)
            | VmInstr::Stfld(_)
            | VmInstr::Ldsfld(_)
            | VmInstr::Stsfld(_)
            | VmInstr::Ldstr(_) => 1 + 2,
            // Every nullary instruction is a lone tag byte.
            VmInstr::Nop
            | VmInstr::Pop
            | VmInstr::Dup
            | VmInstr::LdNull
            | VmInstr::Add
            | VmInstr::Sub
            | VmInstr::Mul
            | VmInstr::Div
            | VmInstr::DivUn
            | VmInstr::Rem
            | VmInstr::RemUn
            | VmInstr::And
            | VmInstr::Or
            | VmInstr::Xor
            | VmInstr::Shl
            | VmInstr::Shr
            | VmInstr::ShrUn
            | VmInstr::Neg
            | VmInstr::Not
            | VmInstr::ConvI4
            | VmInstr::ConvI8
            | VmInstr::ConvU4
            | VmInstr::ConvU8
            | VmInstr::ConvU1
            | VmInstr::ConvU2
            | VmInstr::ConvR4
            | VmInstr::ConvR8
            | VmInstr::ConvRUn
            | VmInstr::Ceq
            | VmInstr::Cgt
            | VmInstr::CgtUn
            | VmInstr::Clt
            | VmInstr::CltUn
            | VmInstr::Ret => 1,
        }
    }

    /// Appends this instruction's bytes (tag + little-endian operands) to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            VmInstr::Nop => out.push(tag::NOP),
            VmInstr::Pop => out.push(tag::POP),
            VmInstr::Dup => out.push(tag::DUP),
            VmInstr::LdNull => out.push(tag::LDNULL),

            VmInstr::LdcI4(v) => {
                out.push(tag::LDC_I4);
                out.extend_from_slice(&v.to_le_bytes());
            }
            VmInstr::LdcI8(v) => {
                out.push(tag::LDC_I8);
                out.extend_from_slice(&v.to_le_bytes());
            }
            VmInstr::LdcR4(v) => {
                out.push(tag::LDC_R4);
                out.extend_from_slice(&v.to_le_bytes());
            }
            VmInstr::LdcR8(v) => {
                out.push(tag::LDC_R8);
                out.extend_from_slice(&v.to_le_bytes());
            }

            VmInstr::Ldarg(n) => push_u16(out, tag::LDARG, *n),
            VmInstr::Starg(n) => push_u16(out, tag::STARG, *n),
            VmInstr::Ldloc(n) => push_u16(out, tag::LDLOC, *n),
            VmInstr::Stloc(n) => push_u16(out, tag::STLOC, *n),

            VmInstr::Add => out.push(tag::ADD),
            VmInstr::Sub => out.push(tag::SUB),
            VmInstr::Mul => out.push(tag::MUL),
            VmInstr::Div => out.push(tag::DIV),
            VmInstr::DivUn => out.push(tag::DIV_UN),
            VmInstr::Rem => out.push(tag::REM),
            VmInstr::RemUn => out.push(tag::REM_UN),
            VmInstr::And => out.push(tag::AND),
            VmInstr::Or => out.push(tag::OR),
            VmInstr::Xor => out.push(tag::XOR),
            VmInstr::Shl => out.push(tag::SHL),
            VmInstr::Shr => out.push(tag::SHR),
            VmInstr::ShrUn => out.push(tag::SHR_UN),
            VmInstr::Neg => out.push(tag::NEG),
            VmInstr::Not => out.push(tag::NOT),

            VmInstr::ConvI4 => out.push(tag::CONV_I4),
            VmInstr::ConvI8 => out.push(tag::CONV_I8),
            VmInstr::ConvU4 => out.push(tag::CONV_U4),
            VmInstr::ConvU8 => out.push(tag::CONV_U8),
            VmInstr::ConvU1 => out.push(tag::CONV_U1),
            VmInstr::ConvU2 => out.push(tag::CONV_U2),
            VmInstr::ConvR4 => out.push(tag::CONV_R4),
            VmInstr::ConvR8 => out.push(tag::CONV_R8),
            VmInstr::ConvRUn => out.push(tag::CONV_R_UN),

            VmInstr::Ceq => out.push(tag::CEQ),
            VmInstr::Cgt => out.push(tag::CGT),
            VmInstr::CgtUn => out.push(tag::CGT_UN),
            VmInstr::Clt => out.push(tag::CLT),
            VmInstr::CltUn => out.push(tag::CLT_UN),

            VmInstr::Br(t) => push_u32(out, tag::BR, *t),
            VmInstr::Brtrue(t) => push_u32(out, tag::BRTRUE, *t),
            VmInstr::Brfalse(t) => push_u32(out, tag::BRFALSE, *t),
            VmInstr::Beq(t) => push_u32(out, tag::BEQ, *t),
            VmInstr::BneUn(t) => push_u32(out, tag::BNE_UN, *t),
            VmInstr::Bge(t) => push_u32(out, tag::BGE, *t),
            VmInstr::BgeUn(t) => push_u32(out, tag::BGE_UN, *t),
            VmInstr::Bgt(t) => push_u32(out, tag::BGT, *t),
            VmInstr::BgtUn(t) => push_u32(out, tag::BGT_UN, *t),
            VmInstr::Ble(t) => push_u32(out, tag::BLE, *t),
            VmInstr::BleUn(t) => push_u32(out, tag::BLE_UN, *t),
            VmInstr::Blt(t) => push_u32(out, tag::BLT, *t),
            VmInstr::BltUn(t) => push_u32(out, tag::BLT_UN, *t),
            VmInstr::Switch(targets) => {
                out.push(tag::SWITCH);
                out.extend_from_slice(&(targets.len() as u32).to_le_bytes());
                for t in targets {
                    out.extend_from_slice(&t.to_le_bytes());
                }
            }

            VmInstr::Call {
                method,
                argc,
                flags,
            } => {
                out.push(tag::CALL);
                out.extend_from_slice(&method.to_le_bytes());
                out.push(*argc);
                out.push(*flags);
            }
            VmInstr::Ldfld(n) => push_u16(out, tag::LDFLD, *n),
            VmInstr::Stfld(n) => push_u16(out, tag::STFLD, *n),
            VmInstr::Ldsfld(n) => push_u16(out, tag::LDSFLD, *n),
            VmInstr::Stsfld(n) => push_u16(out, tag::STSFLD, *n),
            VmInstr::Ldstr(n) => push_u16(out, tag::LDSTR, *n),

            VmInstr::Ret => out.push(tag::RET),
        }
    }

    /// Appends this instruction's bytes with its leading tag byte remapped
    /// through `perm` and its operand values enciphered by `cipher`. The
    /// canonical tag is always [`encode`](Self::encode)'s first byte, so only
    /// that one byte is remapped; the operand bytes come out pre-XORed because
    /// `encode` runs on the already-ciphered instruction.
    pub fn encode_with(&self, out: &mut Vec<u8>, perm: &TagPermutation, cipher: &OperandCipher) {
        let start = out.len();
        cipher.apply(self).encode(out);
        out[start] = perm.forward[out[start] as usize];
        // The `switch` count is written by `encode` from the target list's
        // length, so `cipher.apply` can't reach it; XOR it here with the same
        // 32-bit key so the interpreter's `ReadI4` inverts it like any other
        // 32-bit operand.
        if matches!(self, VmInstr::Switch(_)) {
            let at = start + 1;
            let count = u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
            out[at..at + 4].copy_from_slice(&(count ^ cipher.i32_key as u32).to_le_bytes());
        }
    }

    /// Decodes one instruction from `bytes` starting at `*pos`, advancing `*pos`
    /// past it.
    pub fn decode(bytes: &[u8], pos: &mut usize) -> Result<VmInstr, IsaError> {
        let op = read_u8(bytes, pos)?;
        Self::decode_body(op, bytes, pos)
    }

    /// Decodes one instruction whose tag byte was written through `perm`.
    pub fn decode_with(
        bytes: &[u8],
        pos: &mut usize,
        perm: &TagPermutation,
    ) -> Result<VmInstr, IsaError> {
        let raw = read_u8(bytes, pos)?;
        let op = *perm
            .inverse
            .get(raw as usize)
            .ok_or(IsaError::BadTag(raw))?;
        Self::decode_body(op, bytes, pos)
    }

    /// Decodes the operands of a canonical-tagged instruction (`op` already
    /// mapped back to its canonical index).
    fn decode_body(op: u8, bytes: &[u8], pos: &mut usize) -> Result<VmInstr, IsaError> {
        Ok(match op {
            tag::NOP => VmInstr::Nop,
            tag::POP => VmInstr::Pop,
            tag::DUP => VmInstr::Dup,
            tag::LDNULL => VmInstr::LdNull,

            tag::LDC_I4 => VmInstr::LdcI4(read_i32(bytes, pos)?),
            tag::LDC_I8 => VmInstr::LdcI8(read_i64(bytes, pos)?),
            tag::LDC_R4 => VmInstr::LdcR4(read_i32(bytes, pos)?),
            tag::LDC_R8 => VmInstr::LdcR8(read_i64(bytes, pos)?),

            tag::LDARG => VmInstr::Ldarg(read_u16(bytes, pos)?),
            tag::STARG => VmInstr::Starg(read_u16(bytes, pos)?),
            tag::LDLOC => VmInstr::Ldloc(read_u16(bytes, pos)?),
            tag::STLOC => VmInstr::Stloc(read_u16(bytes, pos)?),

            tag::ADD => VmInstr::Add,
            tag::SUB => VmInstr::Sub,
            tag::MUL => VmInstr::Mul,
            tag::DIV => VmInstr::Div,
            tag::DIV_UN => VmInstr::DivUn,
            tag::REM => VmInstr::Rem,
            tag::REM_UN => VmInstr::RemUn,
            tag::AND => VmInstr::And,
            tag::OR => VmInstr::Or,
            tag::XOR => VmInstr::Xor,
            tag::SHL => VmInstr::Shl,
            tag::SHR => VmInstr::Shr,
            tag::SHR_UN => VmInstr::ShrUn,
            tag::NEG => VmInstr::Neg,
            tag::NOT => VmInstr::Not,

            tag::CONV_I4 => VmInstr::ConvI4,
            tag::CONV_I8 => VmInstr::ConvI8,
            tag::CONV_U4 => VmInstr::ConvU4,
            tag::CONV_U8 => VmInstr::ConvU8,
            tag::CONV_U1 => VmInstr::ConvU1,
            tag::CONV_U2 => VmInstr::ConvU2,
            tag::CONV_R4 => VmInstr::ConvR4,
            tag::CONV_R8 => VmInstr::ConvR8,
            tag::CONV_R_UN => VmInstr::ConvRUn,

            tag::CEQ => VmInstr::Ceq,
            tag::CGT => VmInstr::Cgt,
            tag::CGT_UN => VmInstr::CgtUn,
            tag::CLT => VmInstr::Clt,
            tag::CLT_UN => VmInstr::CltUn,

            tag::BR => VmInstr::Br(read_u32(bytes, pos)?),
            tag::BRTRUE => VmInstr::Brtrue(read_u32(bytes, pos)?),
            tag::BRFALSE => VmInstr::Brfalse(read_u32(bytes, pos)?),
            tag::BEQ => VmInstr::Beq(read_u32(bytes, pos)?),
            tag::BNE_UN => VmInstr::BneUn(read_u32(bytes, pos)?),
            tag::BGE => VmInstr::Bge(read_u32(bytes, pos)?),
            tag::BGE_UN => VmInstr::BgeUn(read_u32(bytes, pos)?),
            tag::BGT => VmInstr::Bgt(read_u32(bytes, pos)?),
            tag::BGT_UN => VmInstr::BgtUn(read_u32(bytes, pos)?),
            tag::BLE => VmInstr::Ble(read_u32(bytes, pos)?),
            tag::BLE_UN => VmInstr::BleUn(read_u32(bytes, pos)?),
            tag::BLT => VmInstr::Blt(read_u32(bytes, pos)?),
            tag::BLT_UN => VmInstr::BltUn(read_u32(bytes, pos)?),
            tag::SWITCH => {
                let count = read_u32(bytes, pos)? as usize;
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(read_u32(bytes, pos)?);
                }
                VmInstr::Switch(targets)
            }

            tag::CALL => {
                let method = read_u16(bytes, pos)?;
                let argc = read_u8(bytes, pos)?;
                let flags = read_u8(bytes, pos)?;
                VmInstr::Call {
                    method,
                    argc,
                    flags,
                }
            }
            tag::LDFLD => VmInstr::Ldfld(read_u16(bytes, pos)?),
            tag::STFLD => VmInstr::Stfld(read_u16(bytes, pos)?),
            tag::LDSFLD => VmInstr::Ldsfld(read_u16(bytes, pos)?),
            tag::STSFLD => VmInstr::Stsfld(read_u16(bytes, pos)?),
            tag::LDSTR => VmInstr::Ldstr(read_u16(bytes, pos)?),

            tag::RET => VmInstr::Ret,

            other => return Err(IsaError::BadTag(other)),
        })
    }
}

/// Decodes a whole bytecode stream into its instructions, each paired with the
/// offset it starts at.
pub fn decode_all(bytes: &[u8]) -> Result<Vec<(u32, VmInstr)>, IsaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let at = pos as u32;
        let instr = VmInstr::decode(bytes, &mut pos)?;
        out.push((at, instr));
    }
    Ok(out)
}

/// Like [`decode_all`], for a stream whose tag bytes were written through
/// `perm`.
pub fn decode_all_with(
    bytes: &[u8],
    perm: &TagPermutation,
) -> Result<Vec<(u32, VmInstr)>, IsaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let at = pos as u32;
        let instr = VmInstr::decode_with(bytes, &mut pos, perm)?;
        out.push((at, instr));
    }
    Ok(out)
}

fn push_u16(out: &mut Vec<u8>, tag: u8, v: u16) {
    out.push(tag);
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, tag: u8, v: u32) {
    out.push(tag);
    out.extend_from_slice(&v.to_le_bytes());
}

fn read_u8(b: &[u8], p: &mut usize) -> Result<u8, IsaError> {
    let v = *b.get(*p).ok_or(IsaError::Truncated)?;
    *p += 1;
    Ok(v)
}

fn read_u16(b: &[u8], p: &mut usize) -> Result<u16, IsaError> {
    let bytes = read_array::<2>(b, p)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_i32(b: &[u8], p: &mut usize) -> Result<i32, IsaError> {
    let bytes = read_array::<4>(b, p)?;
    Ok(i32::from_le_bytes(bytes))
}

fn read_i64(b: &[u8], p: &mut usize) -> Result<i64, IsaError> {
    let bytes = read_array::<8>(b, p)?;
    Ok(i64::from_le_bytes(bytes))
}

fn read_u32(b: &[u8], p: &mut usize) -> Result<u32, IsaError> {
    let bytes = read_array::<4>(b, p)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_array<const N: usize>(b: &[u8], p: &mut usize) -> Result<[u8; N], IsaError> {
    let end = p.checked_add(N).ok_or(IsaError::Truncated)?;
    let slice = b.get(*p..end).ok_or(IsaError::Truncated)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    *p = end;
    Ok(out)
}
