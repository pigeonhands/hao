//! The hao VM instruction set: a normalized, call-free bytecode and its
//! (de)serializer.
//!
//! The VM is a stack machine mirroring `hao-vm`'s CIL interpreter, but its
//! bytecode is *normalized*: the many compact CIL encodings of one operation
//! collapse to a single VM instruction. `ldc.i4.0`..`ldc.i4.8`, `ldc.i4.s` and
//! `ldc.i4` all become [`VmInstr::LdcI4`]; `br.s`/`br` become [`VmInstr::Br`];
//! `ldarg.0`..`ldarg.3`/`ldarg.s`/`ldarg` become [`VmInstr::Ldarg`]. So the
//! interpreter has far fewer handlers than CIL has opcodes.
//!
//! Each instruction serializes as a one-byte tag followed by fixed operands
//! (little-endian): a slot index (`u16`), an immediate (`i32`/`i64`), or a
//! **branch target as an absolute bytecode offset** (`u32`) — `switch` is a
//! `u32` count then that many `u32` targets. The compiler resolves CIL branch
//! labels to these offsets, the same single-map remap the block emitter already
//! does for IL.
//!
//! This is the integer core — 32-bit *and* 64-bit (`ldc.i4`/`ldc.i8`, `conv.*`,
//! and arithmetic/bitwise/compare/branch opcodes that are polymorphic over an
//! operand's `int`/`long` runtime type) — **plus floating point** (`ldc.r4`/
//! `ldc.r8`, `conv.r4`/`conv.r8`/`conv.r.un`, and float arithmetic/compares) —
//! plus method calls, `ldstr`, and field access: instance (`ldfld`/`stfld`) and
//! static (`ldsfld`/`stsfld`). A method using anything not yet modeled is simply
//! left unvirtualized (see the `supported` gate, added with the compiler).
//!
//! The value model is carried entirely at *run time*: the boxed `object[]` stack
//! holds a boxed `int`, `long`, `float` (`Single`) or `double`, and each
//! arithmetic / comparison / conversion opcode dispatches on the operand's boxed
//! type, so one opcode serves every width and the compiler never tracks stack
//! types. Bitwise opcodes stay integer-only; the `.un` compares/branches fork by
//! operand type — *unsigned* for integers, *unordered* (NaN-aware) for floats.
//! `Single` and `Double` are kept distinct (not widened to one float type) so
//! reflection — field get/set, call argument/return boxing — sees the exact
//! declared type. The devirtualizer, which *must* declare each local's CIL type,
//! recovers the per-local type by abstract interpretation of the lifted stream.
//!
//! **Deferred:** several capabilities are intentionally *not* modeled yet.
//! Adding one means a `VmInstr` variant + tag here, a `translate` arm +
//! eligibility in the compiler, and an interpreter handler — the three
//! obfuscator-side touchpoints. A devirtualizer is a separate, independent
//! concern that recovers the VM by analysis; it is not kept in lockstep with
//! this ISA. The deferred set, roughly by cost:
//! - **Arrays** (`newarr`/`ldelem*`/`stelem*`/`ldlen`) — element-typed memory.
//! - **`ldflda`** — managed pointers.
//! - **`box`/`unbox`** — boxing a value type named by a token.
//! - **Exception regions** — try/catch/finally handler tables (the compiler
//!   already rejects any method that has them).
//!
//! The canonical tag bytes are fixed here, but a build does not have to use
//! them: [`TagPermutation`] remaps the leading tag byte and [`OperandCipher`]
//! XORs the operand values, both at the encode boundary (via
//! [`encode_with`](VmInstr::encode_with)) without changing [`VmInstr`]. So each
//! obfuscation run ships a shuffled tag alphabet *and* per-build-keyed operands;
//! two builds of the same method share no bytes beyond structure.

/// A single decoded VM instruction. Branch operands are absolute offsets into
/// the bytecode stream.
#[derive(Debug, Clone, PartialEq)]
pub enum VmInstr {
    // ── stack shuffling ──
    /// Do nothing.
    Nop,
    /// Discard the top of stack.
    Pop,
    /// Duplicate the top of stack.
    Dup,
    /// Push a null reference.
    LdNull,

    // ── constants ──
    /// Push a 32-bit integer immediate.
    LdcI4(i32),
    /// Push a 64-bit integer immediate.
    LdcI8(i64),
    /// Push a `float32` immediate, carried as its IEEE-754 bit pattern (so it
    /// ciphers and serializes exactly like an `i32`; the interpreter
    /// reinterprets the bits).
    LdcR4(i32),
    /// Push a `float64` immediate, carried as its IEEE-754 bit pattern.
    LdcR8(i64),

    // ── arguments / locals (by slot index) ──
    /// Push argument `n`.
    Ldarg(u16),
    /// Pop into argument `n`.
    Starg(u16),
    /// Push local `n`.
    Ldloc(u16),
    /// Pop into local `n`.
    Stloc(u16),

    // ── arithmetic / bitwise (pop two, push one; unary pops one) ──
    // These are polymorphic over the operand's runtime type: the interpreter
    // dispatches `int`-vs-`long` on the boxed operand, so one opcode serves both
    // widths (the compiler never needs to track stack types).
    /// Addition.
    Add,
    /// Subtraction.
    Sub,
    /// Multiplication.
    Mul,
    /// Signed division.
    Div,
    /// Unsigned division.
    DivUn,
    /// Signed remainder.
    Rem,
    /// Unsigned remainder.
    RemUn,
    /// Bitwise AND.
    And,
    /// Bitwise OR.
    Or,
    /// Bitwise XOR.
    Xor,
    /// Shift left.
    Shl,
    /// Arithmetic shift right.
    Shr,
    /// Logical (unsigned) shift right.
    ShrUn,
    /// Negate.
    Neg,
    /// Bitwise complement.
    Not,

    // ── conversions (pop one, push the converted value) ──
    // Like the arithmetic opcodes, each is polymorphic over the source's runtime
    // type (`int` or `long`).
    /// Convert to `int32` (signed; truncates a `long`).
    ConvI4,
    /// Convert to `int64` (signed; sign-extends an `int`).
    ConvI8,
    /// Convert to `int32` treating the source as unsigned.
    ConvU4,
    /// Convert to `int64` treating the source as unsigned (zero-extends an `int`).
    ConvU8,
    /// Convert to `uint8`, zero-extended to `int32`.
    ConvU1,
    /// Convert to `uint16`, zero-extended to `int32`.
    ConvU2,
    /// Convert to `float32`.
    ConvR4,
    /// Convert to `float64`.
    ConvR8,
    /// Convert an *unsigned* integer to `float64`.
    ConvRUn,

    // ── comparisons (pop two, push 0/1) ──
    /// Push 1 if equal.
    Ceq,
    /// Push 1 if greater than (signed).
    Cgt,
    /// Push 1 if greater than (unsigned/unordered).
    CgtUn,
    /// Push 1 if less than (signed).
    Clt,
    /// Push 1 if less than (unsigned/unordered).
    CltUn,

    // ── branches (operand = absolute bytecode offset of the target) ──
    /// Unconditional branch.
    Br(u32),
    /// Branch if the popped value is non-zero.
    Brtrue(u32),
    /// Branch if the popped value is zero.
    Brfalse(u32),
    /// Branch if equal.
    Beq(u32),
    /// Branch if not equal (unordered).
    BneUn(u32),
    /// Branch if greater or equal (signed).
    Bge(u32),
    /// Branch if greater or equal (unsigned/unordered).
    BgeUn(u32),
    /// Branch if greater (signed).
    Bgt(u32),
    /// Branch if greater (unsigned/unordered).
    BgtUn(u32),
    /// Branch if less or equal (signed).
    Ble(u32),
    /// Branch if less or equal (unsigned/unordered).
    BleUn(u32),
    /// Branch if less (signed).
    Blt(u32),
    /// Branch if less (unsigned/unordered).
    BltUn(u32),
    /// Jump-table branch: pop an index, jump to `targets[index]`, else fall
    /// through.
    Switch(Vec<u32>),

    // ── calls, fields, strings ──
    /// Invoke a method (`call`/`callvirt`/`newobj`) by its index in the VM's
    /// `Methods` table. `argc` is the declared parameter count (not the
    /// receiver). `flags`: bit0 `HAS_THIS` (pop a receiver), bit1
    /// `PUSH_RESULT` (push the return value), bit2 `IS_CTOR` (construct a new
    /// object instead of invoking). The interpreter invokes by reflection.
    Call {
        /// Index into the VM's `Methods` table.
        method: u16,
        /// The declared parameter count (not counting the receiver).
        argc: u8,
        /// `HAS_THIS` | `PUSH_RESULT` | `IS_CTOR` (see [`call_flags`]).
        flags: u8,
    },
    /// Load an instance field: pop the object, push `Fields[field]`'s value.
    Ldfld(u16),
    /// Store an instance field: pop a value then a receiver, store into
    /// `Fields[field]`.
    Stfld(u16),
    /// Load a static field: push `Fields[field]`'s value (no receiver).
    Ldsfld(u16),
    /// Store a static field: pop a value into `Fields[field]` (no receiver).
    Stsfld(u16),
    /// Push string literal `Strings[string]`.
    Ldstr(u16),

    // ── return ──
    /// Return (with the top of stack if the method is non-void).
    Ret,
}

/// `Call` flag bits (on [`VmInstr::Call`]'s `flags`).
pub mod call_flags {
    /// Pop a receiver before the arguments (an instance `call`/`callvirt`).
    pub const HAS_THIS: u8 = 1;
    /// Push the invocation's return value.
    pub const PUSH_RESULT: u8 = 2;
    /// Construct a new object (`newobj`) rather than invoke.
    pub const IS_CTOR: u8 = 4;
}

/// Why decoding a bytecode stream failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsaError {
    /// The stream ended partway through an instruction or its operands.
    Truncated,
    /// An opcode tag byte that no [`VmInstr`] uses.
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

// Opcode tag bytes. **Dense (0..N) in VmInstr declaration order**, because the
// interpreter dispatches with a CIL `switch` on the tag: the jump table is one
// entry per tag, so gaps would waste a table slot each. These are the canonical
// values; a build remaps them per [`TagPermutation`] and the interpreter maps
// each fetched tag back through its `OpMap` before this switch.
mod tag {
    pub const NOP: u8 = 0;
    pub const POP: u8 = 1;
    pub const DUP: u8 = 2;
    pub const LDNULL: u8 = 3;

    pub const LDC_I4: u8 = 4;

    pub const LDARG: u8 = 5;
    pub const STARG: u8 = 6;
    pub const LDLOC: u8 = 7;
    pub const STLOC: u8 = 8;

    pub const ADD: u8 = 9;
    pub const SUB: u8 = 10;
    pub const MUL: u8 = 11;
    pub const DIV: u8 = 12;
    pub const DIV_UN: u8 = 13;
    pub const REM: u8 = 14;
    pub const REM_UN: u8 = 15;
    pub const AND: u8 = 16;
    pub const OR: u8 = 17;
    pub const XOR: u8 = 18;
    pub const SHL: u8 = 19;
    pub const SHR: u8 = 20;
    pub const SHR_UN: u8 = 21;
    pub const NEG: u8 = 22;
    pub const NOT: u8 = 23;

    pub const CEQ: u8 = 24;
    pub const CGT: u8 = 25;
    pub const CGT_UN: u8 = 26;
    pub const CLT: u8 = 27;
    pub const CLT_UN: u8 = 28;

    pub const BR: u8 = 29;
    pub const BRTRUE: u8 = 30;
    pub const BRFALSE: u8 = 31;
    pub const BEQ: u8 = 32;
    pub const BNE_UN: u8 = 33;
    pub const BGE: u8 = 34;
    pub const BGE_UN: u8 = 35;
    pub const BGT: u8 = 36;
    pub const BGT_UN: u8 = 37;
    pub const BLE: u8 = 38;
    pub const BLE_UN: u8 = 39;
    pub const BLT: u8 = 40;
    pub const BLT_UN: u8 = 41;
    pub const SWITCH: u8 = 42;

    pub const RET: u8 = 43;

    pub const CALL: u8 = 44;
    pub const LDFLD: u8 = 45;
    pub const LDSTR: u8 = 46;
    pub const LDSFLD: u8 = 47;
    pub const STSFLD: u8 = 48;

    pub const LDC_I8: u8 = 49;
    pub const CONV_I4: u8 = 50;
    pub const CONV_I8: u8 = 51;
    pub const CONV_U4: u8 = 52;
    pub const CONV_U8: u8 = 53;
    pub const CONV_U1: u8 = 54;
    pub const CONV_U2: u8 = 55;

    pub const STFLD: u8 = 56;

    pub const LDC_R4: u8 = 57;
    pub const LDC_R8: u8 = 58;
    pub const CONV_R4: u8 = 59;
    pub const CONV_R8: u8 = 60;
    pub const CONV_R_UN: u8 = 61;
}

/// The number of distinct VM opcodes; the interpreter's dispatch table has this
/// many entries (tags are `0..OPCODE_COUNT`).
pub const OPCODE_COUNT: usize = (tag::CONV_R_UN as usize) + 1;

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
    forward: [u8; OPCODE_COUNT],
    /// `inverse[tag byte] = canonical opcode index`.
    inverse: [u8; OPCODE_COUNT],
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
    /// [`compile`](super::compiler::compile) path and the decode tests.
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
    fn apply(&self, instr: &VmInstr) -> VmInstr {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A representative instruction of every kind — one tag per operand shape and
    /// every nullary op — so the round-trip exercises the full tag table.
    fn sample() -> Vec<VmInstr> {
        vec![
            VmInstr::Nop,
            VmInstr::Pop,
            VmInstr::Dup,
            VmInstr::LdNull,
            VmInstr::LdcI4(-123456),
            VmInstr::LdcI8(-9_000_000_000),
            VmInstr::LdcR4(0x3fc0_0000u32 as i32), // 1.5f bits
            VmInstr::LdcR8(0x4010_0000_0000_0000u64 as i64), // 4.0 bits
            VmInstr::Ldarg(1),
            VmInstr::Starg(2),
            VmInstr::Ldloc(3),
            VmInstr::Stloc(4),
            VmInstr::Add,
            VmInstr::Sub,
            VmInstr::Mul,
            VmInstr::Div,
            VmInstr::DivUn,
            VmInstr::Rem,
            VmInstr::RemUn,
            VmInstr::And,
            VmInstr::Or,
            VmInstr::Xor,
            VmInstr::Shl,
            VmInstr::Shr,
            VmInstr::ShrUn,
            VmInstr::Neg,
            VmInstr::Not,
            VmInstr::ConvI4,
            VmInstr::ConvI8,
            VmInstr::ConvU4,
            VmInstr::ConvU8,
            VmInstr::ConvU1,
            VmInstr::ConvU2,
            VmInstr::ConvR4,
            VmInstr::ConvR8,
            VmInstr::ConvRUn,
            VmInstr::Ceq,
            VmInstr::Cgt,
            VmInstr::CgtUn,
            VmInstr::Clt,
            VmInstr::CltUn,
            VmInstr::Br(10),
            VmInstr::Brtrue(11),
            VmInstr::Brfalse(12),
            VmInstr::Beq(13),
            VmInstr::BneUn(14),
            VmInstr::Bge(15),
            VmInstr::BgeUn(16),
            VmInstr::Bgt(17),
            VmInstr::BgtUn(18),
            VmInstr::Ble(19),
            VmInstr::BleUn(20),
            VmInstr::Blt(21),
            VmInstr::BltUn(22),
            VmInstr::Switch(vec![100, 200, 300]),
            VmInstr::Call {
                method: 5,
                argc: 2,
                flags: call_flags::HAS_THIS | call_flags::PUSH_RESULT,
            },
            VmInstr::Ldfld(6),
            VmInstr::Stfld(10),
            VmInstr::Ldsfld(8),
            VmInstr::Stsfld(9),
            VmInstr::Ldstr(7),
            VmInstr::Ret,
        ]
    }

    #[test]
    fn encode_decode_round_trips_every_instruction() {
        let instrs = sample();
        let mut bytes = Vec::new();
        for i in &instrs {
            i.encode(&mut bytes);
        }
        let decoded: Vec<VmInstr> = decode_all(&bytes)
            .unwrap()
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert_eq!(decoded, instrs);
    }

    #[test]
    fn decode_all_reports_offsets() {
        let mut bytes = Vec::new();
        VmInstr::Nop.encode(&mut bytes); // 1 byte  @0
        VmInstr::LdcI4(7).encode(&mut bytes); // 5 bytes @1
        VmInstr::Ret.encode(&mut bytes); // 1 byte  @6
        let decoded = decode_all(&bytes).unwrap();
        let offsets: Vec<u32> = decoded.iter().map(|(at, _)| *at).collect();
        assert_eq!(offsets, vec![0, 1, 6]);
    }

    #[test]
    fn truncated_operand_is_an_error() {
        // LDC_I4 tag with only two of its four operand bytes.
        let bytes = [tag::LDC_I4, 0x01, 0x02];
        assert_eq!(decode_all(&bytes), Err(IsaError::Truncated));
    }

    #[test]
    fn unknown_tag_is_an_error() {
        let bytes = [0xAAu8];
        assert_eq!(decode_all(&bytes), Err(IsaError::BadTag(0xAA)));
    }

    /// A reversed-alphabet permutation: the blob's tag bytes differ from the
    /// canonical encoding, yet `decode_with` recovers every instruction.
    #[test]
    fn tag_permutation_round_trips() {
        let mut forward = [0u8; OPCODE_COUNT];
        for (i, slot) in forward.iter_mut().enumerate() {
            *slot = (OPCODE_COUNT - 1 - i) as u8;
        }
        let perm = TagPermutation::new(forward);

        let instrs = sample();
        let mut permuted = Vec::new();
        let mut plain = Vec::new();
        let plain_cipher = OperandCipher::identity();
        for i in &instrs {
            i.encode_with(&mut permuted, &perm, &plain_cipher);
            i.encode(&mut plain);
        }
        // The permuted stream is genuinely different (tags remapped)...
        assert_ne!(
            permuted, plain,
            "a non-identity permutation changes the bytes"
        );
        // ...but decodes back to exactly the same instructions.
        let decoded: Vec<VmInstr> = decode_all_with(&permuted, &perm)
            .unwrap()
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert_eq!(decoded, instrs);
    }

    #[test]
    fn identity_tag_and_cipher_match_plain_encoding() {
        let perm = TagPermutation::identity();
        let cipher = OperandCipher::identity();
        let instrs = sample();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for i in &instrs {
            i.encode_with(&mut a, &perm, &cipher);
            i.encode(&mut b);
        }
        assert_eq!(a, b);
    }

    /// A non-zero operand cipher (with the identity tag map, to isolate the
    /// operand axis): the enciphered stream differs from the plain one, yet
    /// XORing the same keys back recovers every operand — exactly the inverse
    /// the interpreter's `ReadU16`/`ReadI4`/`ReadI8` helpers apply at run time.
    ///
    /// `Switch` is excluded here: its count is ciphered too (see
    /// [`switch_count_and_targets_are_ciphered`]), which makes the stream
    /// deliberately *not* walkable by the generic structural decoder without the
    /// key — so it is checked at the byte level instead.
    #[test]
    fn operand_cipher_round_trips() {
        let perm = TagPermutation::identity();
        let cipher = OperandCipher {
            u16_key: 0xBEEF,
            i32_key: 0x1234_5678,
            i64_key: -0x0123_4567_89AB_CDEF,
        };

        let instrs: Vec<VmInstr> = sample()
            .into_iter()
            .filter(|i| !matches!(i, VmInstr::Switch(_)))
            .collect();
        let mut ciphered = Vec::new();
        let mut plain = Vec::new();
        for i in &instrs {
            i.encode_with(&mut ciphered, &perm, &cipher);
            i.encode(&mut plain);
        }
        // Enciphering genuinely changes the bytes (the sample has rich operands).
        assert_ne!(
            ciphered, plain,
            "a non-zero cipher changes the operand bytes"
        );

        // Decode the ciphered stream, then XOR each operand's key back and
        // confirm we land on the originals.
        let decoded: Vec<VmInstr> = decode_all_with(&ciphered, &perm)
            .unwrap()
            .into_iter()
            .map(|(_, i)| cipher.apply(&i))
            .collect();
        assert_eq!(decoded, instrs);
    }

    /// The `switch` count *and* every table entry are XORed with the 32-bit key,
    /// so the interpreter's `ReadI4` (which ciphers uniformly) inverts the count
    /// just like a target. Checked at the byte level because a ciphered count
    /// makes the stream unwalkable by the generic decoder.
    #[test]
    fn switch_count_and_targets_are_ciphered() {
        let perm = TagPermutation::identity();
        let cipher = OperandCipher {
            u16_key: 0,
            i32_key: 0x0BAD_F00D,
            i64_key: 0,
        };
        let k = cipher.i32_key as u32;

        let targets = [100u32, 200, 300];
        let mut got = Vec::new();
        VmInstr::Switch(targets.to_vec()).encode_with(&mut got, &perm, &cipher);

        let mut want = vec![tag::SWITCH];
        want.extend_from_slice(&((targets.len() as u32) ^ k).to_le_bytes());
        for t in targets {
            want.extend_from_slice(&(t ^ k).to_le_bytes());
        }
        assert_eq!(got, want);
    }
}
