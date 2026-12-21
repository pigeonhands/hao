//! Per-build encodings layered over the canonical bytecode: the tag-byte
//! permutation and the operand-value cipher.

use super::{VmInstr, OPCODE_COUNT};

/// A per-build remapping of the opcode tag byte.
///
/// The canonical tags above are fixed in the source, but each obfuscation run
/// writes the blob with a shuffled tag alphabet so two builds of the same method
/// look different and a reader cannot match tags against this table. This remaps
/// only the leading tag byte; operand *values* are randomized separately by
/// [`OperandCipher`]. The emitted interpreter carries the
/// [`inverse`](Self::inverse_table) table (as its `OpMap` field) and maps each
/// fetched tag back to its canonical index before dispatching.
#[derive(Debug, Clone)]
pub struct TagPermutation {
    /// `forward[canonical] = tag byte written to the blob`.
    pub(super) forward: [u8; OPCODE_COUNT],
    /// `inverse[tag byte] = canonical opcode index`.
    pub(super) inverse: [u8; OPCODE_COUNT],
}

impl TagPermutation {
    /// The identity mapping (tags unchanged).
    pub fn identity() -> Self {
        let mut t = [0u8; OPCODE_COUNT];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = i as u8;
        }
        Self {
            forward: t,
            inverse: t,
        }
    }

    /// Builds a permutation from `forward`, which must be a permutation of
    /// `0..OPCODE_COUNT` (each canonical index mapped to a distinct tag byte).
    pub fn new(forward: [u8; OPCODE_COUNT]) -> Self {
        let mut inverse = [0u8; OPCODE_COUNT];
        for (canonical, &tag) in forward.iter().enumerate() {
            debug_assert!((tag as usize) < OPCODE_COUNT, "tag out of range");
            inverse[tag as usize] = canonical as u8;
        }
        Self { forward, inverse }
    }

    /// `inverse[tag] = canonical`: what the interpreter stores as `OpMap` so it
    /// can map each fetched tag back before dispatch.
    pub fn inverse_table(&self) -> &[u8; OPCODE_COUNT] {
        &self.inverse
    }
}

/// A per-build cipher over instruction *operand values* (not the tag byte,
/// which [`TagPermutation`] owns). Each rich operand width carries its own XOR
/// key drawn from the build RNG, so two builds encode the same slot index,
/// immediate or branch target as different bytes.
///
/// XOR is self-inverse: the compiler applies the key at encode time
/// ([`VmInstr::encode_with`]) and the interpreter's operand-read helpers
/// (`ReadU16`/`ReadI4`/`ReadI8`) XOR the same key back as they decode. The keys
/// live only as `ldc` literals inside those helpers, so — unlike the tag
/// `OpMap` — no extra blob field is needed. The 1-byte `Call` operands
/// (`argc`/`flags`) are deliberately left plaintext: they are read through the
/// same byte helper as the opcode tag, which [`TagPermutation`] already covers.
#[derive(Debug, Clone, Copy)]
pub struct OperandCipher {
    /// XOR key for `u16` operands: slot indices and the `Call` method-table
    /// index.
    pub u16_key: u16,
    /// XOR key for 32-bit operands: `ldc.i4` immediates, branch targets, and the
    /// `switch` count and each of its table entries.
    pub i32_key: i32,
    /// XOR key for `ldc.i8` 64-bit immediates.
    pub i64_key: i64,
}

impl OperandCipher {
    /// The no-op cipher (all keys zero): XOR leaves every operand unchanged, so
    /// encoding matches the plain [`VmInstr::encode`]. Used by the plaintext
    /// [`compile`](super::super::compiler::compile) path and the decode tests.
    pub fn identity() -> Self {
        Self {
            u16_key: 0,
            i32_key: 0,
            i64_key: 0,
        }
    }

    /// Returns a copy of `instr` with its operand values XORed by the matching
    /// key. Self-inverse (the same call enciphers and deciphers). The `switch`
    /// *count* is not an operand of [`VmInstr`] — it is derived from the target
    /// list at encode time — so [`VmInstr::encode_with`] ciphers it separately.
    pub(super) fn apply(&self, instr: &VmInstr) -> VmInstr {
        let k16 = self.u16_key;
        let k32 = self.i32_key as u32;
        match instr {
            VmInstr::LdcI4(v) => VmInstr::LdcI4(v ^ self.i32_key),
            VmInstr::LdcI8(v) => VmInstr::LdcI8(v ^ self.i64_key),
            VmInstr::LdcR4(v) => VmInstr::LdcR4(v ^ self.i32_key),
            VmInstr::LdcR8(v) => VmInstr::LdcR8(v ^ self.i64_key),

            VmInstr::Ldarg(n) => VmInstr::Ldarg(n ^ k16),
            VmInstr::Starg(n) => VmInstr::Starg(n ^ k16),
            VmInstr::Ldloc(n) => VmInstr::Ldloc(n ^ k16),
            VmInstr::Stloc(n) => VmInstr::Stloc(n ^ k16),

            VmInstr::Br(t) => VmInstr::Br(t ^ k32),
            VmInstr::Brtrue(t) => VmInstr::Brtrue(t ^ k32),
            VmInstr::Brfalse(t) => VmInstr::Brfalse(t ^ k32),
            VmInstr::Beq(t) => VmInstr::Beq(t ^ k32),
            VmInstr::BneUn(t) => VmInstr::BneUn(t ^ k32),
            VmInstr::Bge(t) => VmInstr::Bge(t ^ k32),
            VmInstr::BgeUn(t) => VmInstr::BgeUn(t ^ k32),
            VmInstr::Bgt(t) => VmInstr::Bgt(t ^ k32),
            VmInstr::BgtUn(t) => VmInstr::BgtUn(t ^ k32),
            VmInstr::Ble(t) => VmInstr::Ble(t ^ k32),
            VmInstr::BleUn(t) => VmInstr::BleUn(t ^ k32),
            VmInstr::Blt(t) => VmInstr::Blt(t ^ k32),
            VmInstr::BltUn(t) => VmInstr::BltUn(t ^ k32),
            VmInstr::Switch(targets) => VmInstr::Switch(targets.iter().map(|t| t ^ k32).collect()),

            VmInstr::Call {
                method,
                argc,
                flags,
            } => VmInstr::Call {
                method: method ^ k16,
                argc: *argc,
                flags: *flags,
            },
            VmInstr::Ldfld(n) => VmInstr::Ldfld(n ^ k16),
            VmInstr::Stfld(n) => VmInstr::Stfld(n ^ k16),
            VmInstr::Ldsfld(n) => VmInstr::Ldsfld(n ^ k16),
            VmInstr::Stsfld(n) => VmInstr::Stsfld(n ^ k16),
            VmInstr::Ldstr(n) => VmInstr::Ldstr(n ^ k16),

            // Nullary instructions and ones with no rich operand are unchanged.
            other => other.clone(),
        }
    }
}
