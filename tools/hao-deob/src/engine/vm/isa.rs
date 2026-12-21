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
//!   wrapping), keystream byte `state >> 24`.
//!
//! The *meaning* of each canonical index is not baked in here: it is recovered
//! per build by [`model`](super::model), which analyses the interpreter's
//! dispatch `switch` and hands back a [`Semantic`](super::model::Semantic) per
//! index. This module owns only the framing (tag + operand widths), the
//! keystream and the operand cipher; [`super::model::decode_all`] drives the
//! actual decode with the recovered semantics.

/// glibc LCG multiplier — the recurrence hao-obf emits, and the fallback when the
/// `* a + c` constants can't be read out of a decrypt loop.
pub(crate) const DEFAULT_A: u32 = 1_103_515_245;
/// glibc LCG increment (see [`DEFAULT_A`]).
pub(crate) const DEFAULT_C: u32 = 12_345;

/// The keystream LCG that XOR-encrypts the bytecode blob: `state = state*a + c`
/// (32-bit wrapping), keystream byte `state >> 24` (the high byte, which mixes
/// faster than the low byte of a power-of-two-modulus LCG), seeded by `seed`. All three
/// fields are recovered from the emitted decrypt loop (by
/// [`super::tables::recover_lcg`]), so a build that uses a different recurrence — not
/// just a different seed — is still handled.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lcg {
    pub(crate) seed: i32,
    pub(crate) a: u32,
    pub(crate) c: u32,
}

impl Lcg {
    /// Decrypts `blob` byte-for-byte with the keystream. XOR is self-inverse, so
    /// this is exactly the obfuscator's encrypt step run again.
    pub(crate) fn decrypt(&self, blob: &[u8]) -> Vec<u8> {
        let mut state = self.seed as u32;
        blob.iter()
            .map(|&b| {
                let ks = (state >> 24) as u8;
                state = state.wrapping_mul(self.a).wrapping_add(self.c);
                b ^ ks
            })
            .collect()
    }
}

/// Decrypts `blob` with the keystream seeded by `key` and the default
/// recurrence. Retained for the compressor loader, whose payload shares the
/// keystream; the VM path recovers the full [`Lcg`] instead.
pub(crate) fn lcg_decrypt(blob: &[u8], key: i32) -> Vec<u8> {
    Lcg {
        seed: key,
        a: DEFAULT_A,
        c: DEFAULT_C,
    }
    .decrypt(blob)
}

/// A single decoded VM instruction. Branch operands are absolute offsets into
/// the bytecode stream. Mirrors the operations the interpreter implements; the
/// lifter ([`super`]) turns each back into CIL.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VmInstr {
    Nop,
    Pop,
    Dup,
    LdNull,
    LdcI4(i32),
    LdcI8(i64),
    /// 32-bit float immediate (the interpreter carries it as its IEEE-754 bit
    /// pattern in the same operand slot as `LdcI4`, so it ciphers identically).
    LdcR4(f32),
    /// 64-bit float immediate (IEEE-754 bits, like `LdcI8`).
    LdcR8(f64),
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
    /// Convert to 32-bit float.
    ConvR4,
    /// Convert to 64-bit float.
    ConvR8,
    /// Convert an unsigned integer to a 64-bit float.
    ConvRUn,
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
    /// Store to an instance field: pops the value then the receiver.
    Stfld(u16),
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

/// The number of distinct VM opcodes hao-obf's interpreter emits; its `OpMap`
/// has this many entries, which is also how many handler cases
/// [`model`](super::model) recovers. The tag-inverse table is a fixed-size array
/// of this width (a VM with a different opcode *count* would need a `Vec`-backed
/// permutation — see the devirtualizer's out-of-scope notes).
pub(crate) const OPCODE_COUNT: usize = 62;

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

    /// The canonical opcode index a fetched tag byte maps back to, or `None` for
    /// a tag outside the table.
    pub(super) fn canonical(&self, tag: u8) -> Option<u8> {
        self.inverse.get(tag as usize).copied()
    }
}

/// The per-build operand cipher: each build XORs its operands with three
/// width-keyed constants before serializing them, so the bytecode is unreadable
/// without the keys. XOR is self-inverse, so the decoder applies the same keys
/// to recover the plaintext operands. The keys are recovered statically from
/// the interpreter's `ReadU16`/`ReadI4`/`ReadI8` helper bodies (a trailing
/// `xor` against a literal; a key of `0` means the obfuscator emitted no `xor`,
/// i.e. the identity cipher — [`OperandCipher::IDENTITY`]).
///
/// Which key covers which operand mirrors the interpreter's own reader choice:
/// `u16_key` for every table index (slots, `Call` method, field/string
/// indices), `i32_key` for 32-bit immediates, branch targets and the `switch`
/// count+table, `i64_key` for 64-bit immediates. The 1-byte `Call` argc/flags
/// are read as raw bytes (covered already by the tag permutation), so they are
/// not operand-ciphered.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OperandCipher {
    pub(crate) u16_key: u16,
    pub(crate) i32_key: i32,
    pub(crate) i64_key: i64,
}

impl OperandCipher {
    /// No cipher — reproduces a build that emitted no operand `xor`s.
    pub(crate) const IDENTITY: Self = Self {
        u16_key: 0,
        i32_key: 0,
        i64_key: 0,
    };

    pub(super) fn u16(&self, v: u16) -> u16 {
        v ^ self.u16_key
    }
    pub(super) fn i32(&self, v: i32) -> i32 {
        v ^ self.i32_key
    }
    pub(super) fn i64(&self, v: i64) -> i64 {
        v ^ self.i64_key
    }
    /// Branch targets and `switch` entries are `u32` but share the 32-bit key.
    pub(super) fn u32(&self, v: u32) -> u32 {
        v ^ (self.i32_key as u32)
    }
}

pub(super) fn read_u8(b: &[u8], p: &mut usize) -> Result<u8, IsaError> {
    let v = *b.get(*p).ok_or(IsaError::Truncated)?;
    *p += 1;
    Ok(v)
}

pub(super) fn read_u16(b: &[u8], p: &mut usize) -> Result<u16, IsaError> {
    Ok(u16::from_le_bytes(read_array::<2>(b, p)?))
}

pub(super) fn read_i32(b: &[u8], p: &mut usize) -> Result<i32, IsaError> {
    Ok(i32::from_le_bytes(read_array::<4>(b, p)?))
}

pub(super) fn read_i64(b: &[u8], p: &mut usize) -> Result<i64, IsaError> {
    Ok(i64::from_le_bytes(read_array::<8>(b, p)?))
}

pub(super) fn read_u32(b: &[u8], p: &mut usize) -> Result<u32, IsaError> {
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
