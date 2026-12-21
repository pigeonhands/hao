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

mod codec;
mod keys;
mod tag;
#[cfg(test)]
mod tests;

pub use codec::{decode_all, decode_all_with};
pub use keys::{OperandCipher, TagPermutation};

/// The number of distinct VM opcodes; the interpreter's dispatch table has this
/// many entries (tags are `0..OPCODE_COUNT`).
pub const OPCODE_COUNT: usize = (tag::CONV_R_UN as usize) + 1;
