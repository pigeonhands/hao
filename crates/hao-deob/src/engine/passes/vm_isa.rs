//! The devirtualizer's **own** model of hao-obf's VM bytecode format — a
//! reverse-engineered decoder, independent of `hao-obf`.
//!
//! hao-obf and hao-deob are independent adversaries: the deobfuscator does not
//! import the obfuscator's ISA decoder, it reconstructs the format by analysis
//! and decodes with its own code. This module is that code. If a future hao-obf
//! build changes the encoding, this decoder is allowed to fall behind until it
//! is re-analyzed — the devirtualizer is best-effort, never kept in lockstep.
//!
//! What was recovered by analysis of an emitted `HaoVm` interpreter:
//!
//! - **Framing.** Each instruction is a one-byte tag followed by fixed
//!   little-endian operands: a slot index (`u16`), an immediate (`i32`/`i64`),
//!   or a branch target as an absolute bytecode offset (`u32`); `switch` is a
//!   `u32` count then that many `u32` targets.
//! - **Tag permutation.** The leading tag byte is remapped per build. The
//!   interpreter's `.cctor` embeds the inverse table (`OpMap[tag] = canonical`),
//!   which the pass reads statically ([`TagPermutation::from_inverse_table`]);
//!   operands are not remapped.
//! - **Keystream.** The bytecode blob (and the compressor's payload) is XORed
//!   with an LCG keystream seeded by a key the `.cctor` embeds
//!   ([`lcg_decrypt`]); the recurrence is `state = state*A + C` (32-bit
//!   wrapping), keystream byte `state & 0xff`.
//!
//! The canonical opcode indices below are the devirtualizer's naming of the
//! operations; a build's blob never uses them directly (they are remapped), and
//! they need not match any constant in hao-obf.

/// LCG multiplier of the keystream (recovered from the emitted decrypt loop).
const LCG_A: u32 = 1_103_515_245;
/// LCG increment of the keystream.
const LCG_C: u32 = 12_345;

/// Decrypts `blob` with the LCG keystream seeded by `key`.
///
/// The keystream is XORed byte-for-byte, so this is its own inverse (the
/// obfuscator encrypts with the same recurrence). The pass recovers `key`
/// statically from the interpreter's `.cctor` (or the compressor loader) and
/// calls this before [`decode_all_with`].
pub(crate) fn lcg_decrypt(blob: &[u8], key: i32) -> Vec<u8> {
    let mut state = key as u32;
    blob.iter()
        .map(|&b| {
            let ks = (state & 0xff) as u8;
            state = state.wrapping_mul(LCG_A).wrapping_add(LCG_C);
            b ^ ks
        })
        .collect()
}

/// A single decoded VM instruction. Branch operands are absolute offsets into
/// the bytecode stream. Mirrors the operations the interpreter implements; the
/// lifter ([`super::vm`]) turns each back into CIL.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VmInstr {
    Nop,
    Pop,
    Dup,
    LdNull,
    LdcI4(i32),
    LdcI8(i64),
    Ldarg(u16),
    Starg(u16),
    Ldloc(u16),
    Stloc(u16),
    Add,
    Sub,
    Mul,
    Div,
    DivUn,
    Rem,
    RemUn,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    ShrUn,
    Neg,
    Not,
    ConvI4,
    ConvI8,
    ConvU4,
    ConvU8,
    ConvU1,
    ConvU2,
    Ceq,
    Cgt,
    CgtUn,
    Clt,
    CltUn,
    Br(u32),
    Brtrue(u32),
    Brfalse(u32),
    Beq(u32),
    BneUn(u32),
    Bge(u32),
    BgeUn(u32),
    Bgt(u32),
    BgtUn(u32),
    Ble(u32),
    BleUn(u32),
    Blt(u32),
    BltUn(u32),
    Switch(Vec<u32>),
    /// Invoke a method by its index in the VM's `Methods` table. `argc` is the
    /// declared parameter count (not the receiver). `flags`: see [`call_flags`].
    Call {
        method: u16,
        argc: u8,
        flags: u8,
    },
    Ldfld(u16),
    Ldsfld(u16),
    Stsfld(u16),
    Ldstr(u16),
    Ret,
}

/// `Call` flag bits (on [`VmInstr::Call`]'s `flags`).
pub(crate) mod call_flags {
    /// Pop a receiver before the arguments (an instance `call`/`callvirt`).
    pub(crate) const HAS_THIS: u8 = 1;
    /// Push the invocation's return value.
    pub(crate) const PUSH_RESULT: u8 = 2;
    /// Construct a new object (`newobj`) rather than invoke.
    pub(crate) const IS_CTOR: u8 = 4;
}

/// Canonical opcode indices, dense `0..OPCODE_COUNT` in the interpreter's
/// dispatch order (what `OpMap` maps a fetched tag back to).
mod op {
    pub(super) const NOP: u8 = 0;
    pub(super) const POP: u8 = 1;
    pub(super) const DUP: u8 = 2;
    pub(super) const LDNULL: u8 = 3;
    pub(super) const LDC_I4: u8 = 4;
    pub(super) const LDARG: u8 = 5;
    pub(super) const STARG: u8 = 6;
    pub(super) const LDLOC: u8 = 7;
    pub(super) const STLOC: u8 = 8;
    pub(super) const ADD: u8 = 9;
    pub(super) const SUB: u8 = 10;
    pub(super) const MUL: u8 = 11;
    pub(super) const DIV: u8 = 12;
    pub(super) const DIV_UN: u8 = 13;
    pub(super) const REM: u8 = 14;
    pub(super) const REM_UN: u8 = 15;
    pub(super) const AND: u8 = 16;
    pub(super) const OR: u8 = 17;
    pub(super) const XOR: u8 = 18;
    pub(super) const SHL: u8 = 19;
    pub(super) const SHR: u8 = 20;
    pub(super) const SHR_UN: u8 = 21;
    pub(super) const NEG: u8 = 22;
    pub(super) const NOT: u8 = 23;
    pub(super) const CEQ: u8 = 24;
    pub(super) const CGT: u8 = 25;
    pub(super) const CGT_UN: u8 = 26;
    pub(super) const CLT: u8 = 27;
    pub(super) const CLT_UN: u8 = 28;
    pub(super) const BR: u8 = 29;
    pub(super) const BRTRUE: u8 = 30;
    pub(super) const BRFALSE: u8 = 31;
    pub(super) const BEQ: u8 = 32;
    pub(super) const BNE_UN: u8 = 33;
    pub(super) const BGE: u8 = 34;
    pub(super) const BGE_UN: u8 = 35;
    pub(super) const BGT: u8 = 36;
    pub(super) const BGT_UN: u8 = 37;
    pub(super) const BLE: u8 = 38;
    pub(super) const BLE_UN: u8 = 39;
    pub(super) const BLT: u8 = 40;
    pub(super) const BLT_UN: u8 = 41;
    pub(super) const SWITCH: u8 = 42;
    pub(super) const RET: u8 = 43;
    pub(super) const CALL: u8 = 44;
    pub(super) const LDFLD: u8 = 45;
    pub(super) const LDSTR: u8 = 46;
    pub(super) const LDSFLD: u8 = 47;
    pub(super) const STSFLD: u8 = 48;
    pub(super) const LDC_I8: u8 = 49;
    pub(super) const CONV_I4: u8 = 50;
    pub(super) const CONV_I8: u8 = 51;
    pub(super) const CONV_U4: u8 = 52;
    pub(super) const CONV_U8: u8 = 53;
    pub(super) const CONV_U1: u8 = 54;
    pub(super) const CONV_U2: u8 = 55;
}

/// The number of distinct VM opcodes; the recovered `OpMap` has this many
/// entries (canonical indices are `0..OPCODE_COUNT`).
pub(crate) const OPCODE_COUNT: usize = (op::CONV_U2 as usize) + 1;

/// Why decoding a bytecode stream failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IsaError {
    /// The stream ended partway through an instruction or its operands.
    Truncated,
    /// A tag byte that maps to no known opcode.
    BadTag(u8),
}

impl std::fmt::Display for IsaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IsaError::Truncated => f.write_str("bytecode stream ended mid-instruction"),
            IsaError::BadTag(t) => write!(f, "unknown VM opcode tag {t:#04x}"),
        }
    }
}

impl std::error::Error for IsaError {}

/// The per-build tag-byte remapping, as recovered from the interpreter's
/// `OpMap` (the `inverse[tag] = canonical` table its `.cctor` embeds).
#[derive(Debug, Clone)]
pub(crate) struct TagPermutation {
    inverse: [u8; OPCODE_COUNT],
}

impl TagPermutation {
    /// Builds the permutation from the recovered `OpMap` (`inverse[tag] =
    /// canonical opcode index`). This is all the decoder needs — operands are
    /// not remapped, so the forward table is never used.
    pub(crate) fn from_inverse_table(inverse: [u8; OPCODE_COUNT]) -> Self {
        Self { inverse }
    }
}

/// Decodes a whole bytecode stream whose tag bytes were written through `perm`,
/// pairing each instruction with the offset it starts at.
pub(crate) fn decode_all_with(
    bytes: &[u8],
    perm: &TagPermutation,
) -> Result<Vec<(u32, VmInstr)>, IsaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let at = pos as u32;
        let raw = read_u8(bytes, &mut pos)?;
        let canonical = *perm
            .inverse
            .get(raw as usize)
            .ok_or(IsaError::BadTag(raw))?;
        let instr = decode_body(canonical, bytes, &mut pos)?;
        out.push((at, instr));
    }
    Ok(out)
}

/// Decodes the operands of a canonical-tagged instruction (`op` already mapped
/// back through `OpMap`).
fn decode_body(opcode: u8, bytes: &[u8], pos: &mut usize) -> Result<VmInstr, IsaError> {
    Ok(match opcode {
        op::NOP => VmInstr::Nop,
        op::POP => VmInstr::Pop,
        op::DUP => VmInstr::Dup,
        op::LDNULL => VmInstr::LdNull,
        op::LDC_I4 => VmInstr::LdcI4(read_i32(bytes, pos)?),
        op::LDC_I8 => VmInstr::LdcI8(read_i64(bytes, pos)?),
        op::LDARG => VmInstr::Ldarg(read_u16(bytes, pos)?),
        op::STARG => VmInstr::Starg(read_u16(bytes, pos)?),
        op::LDLOC => VmInstr::Ldloc(read_u16(bytes, pos)?),
        op::STLOC => VmInstr::Stloc(read_u16(bytes, pos)?),
        op::ADD => VmInstr::Add,
        op::SUB => VmInstr::Sub,
        op::MUL => VmInstr::Mul,
        op::DIV => VmInstr::Div,
        op::DIV_UN => VmInstr::DivUn,
        op::REM => VmInstr::Rem,
        op::REM_UN => VmInstr::RemUn,
        op::AND => VmInstr::And,
        op::OR => VmInstr::Or,
        op::XOR => VmInstr::Xor,
        op::SHL => VmInstr::Shl,
        op::SHR => VmInstr::Shr,
        op::SHR_UN => VmInstr::ShrUn,
        op::NEG => VmInstr::Neg,
        op::NOT => VmInstr::Not,
        op::CONV_I4 => VmInstr::ConvI4,
        op::CONV_I8 => VmInstr::ConvI8,
        op::CONV_U4 => VmInstr::ConvU4,
        op::CONV_U8 => VmInstr::ConvU8,
        op::CONV_U1 => VmInstr::ConvU1,
        op::CONV_U2 => VmInstr::ConvU2,
        op::CEQ => VmInstr::Ceq,
        op::CGT => VmInstr::Cgt,
        op::CGT_UN => VmInstr::CgtUn,
        op::CLT => VmInstr::Clt,
        op::CLT_UN => VmInstr::CltUn,
        op::BR => VmInstr::Br(read_u32(bytes, pos)?),
        op::BRTRUE => VmInstr::Brtrue(read_u32(bytes, pos)?),
        op::BRFALSE => VmInstr::Brfalse(read_u32(bytes, pos)?),
        op::BEQ => VmInstr::Beq(read_u32(bytes, pos)?),
        op::BNE_UN => VmInstr::BneUn(read_u32(bytes, pos)?),
        op::BGE => VmInstr::Bge(read_u32(bytes, pos)?),
        op::BGE_UN => VmInstr::BgeUn(read_u32(bytes, pos)?),
        op::BGT => VmInstr::Bgt(read_u32(bytes, pos)?),
        op::BGT_UN => VmInstr::BgtUn(read_u32(bytes, pos)?),
        op::BLE => VmInstr::Ble(read_u32(bytes, pos)?),
        op::BLE_UN => VmInstr::BleUn(read_u32(bytes, pos)?),
        op::BLT => VmInstr::Blt(read_u32(bytes, pos)?),
        op::BLT_UN => VmInstr::BltUn(read_u32(bytes, pos)?),
        op::SWITCH => {
            let count = read_u32(bytes, pos)? as usize;
            let mut targets = Vec::with_capacity(count);
            for _ in 0..count {
                targets.push(read_u32(bytes, pos)?);
            }
            VmInstr::Switch(targets)
        }
        op::CALL => {
            let method = read_u16(bytes, pos)?;
            let argc = read_u8(bytes, pos)?;
            let flags = read_u8(bytes, pos)?;
            VmInstr::Call {
                method,
                argc,
                flags,
            }
        }
        op::LDFLD => VmInstr::Ldfld(read_u16(bytes, pos)?),
        op::LDSFLD => VmInstr::Ldsfld(read_u16(bytes, pos)?),
        op::STSFLD => VmInstr::Stsfld(read_u16(bytes, pos)?),
        op::LDSTR => VmInstr::Ldstr(read_u16(bytes, pos)?),
        op::RET => VmInstr::Ret,
        other => return Err(IsaError::BadTag(other)),
    })
}

fn read_u8(b: &[u8], p: &mut usize) -> Result<u8, IsaError> {
    let v = *b.get(*p).ok_or(IsaError::Truncated)?;
    *p += 1;
    Ok(v)
}

fn read_u16(b: &[u8], p: &mut usize) -> Result<u16, IsaError> {
    Ok(u16::from_le_bytes(read_array::<2>(b, p)?))
}

fn read_i32(b: &[u8], p: &mut usize) -> Result<i32, IsaError> {
    Ok(i32::from_le_bytes(read_array::<4>(b, p)?))
}

fn read_i64(b: &[u8], p: &mut usize) -> Result<i64, IsaError> {
    Ok(i64::from_le_bytes(read_array::<8>(b, p)?))
}

fn read_u32(b: &[u8], p: &mut usize) -> Result<u32, IsaError> {
    Ok(u32::from_le_bytes(read_array::<4>(b, p)?))
}

fn read_array<const N: usize>(b: &[u8], p: &mut usize) -> Result<[u8; N], IsaError> {
    let end = p.checked_add(N).ok_or(IsaError::Truncated)?;
    let slice = b.get(*p..end).ok_or(IsaError::Truncated)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    *p = end;
    Ok(out)
}
