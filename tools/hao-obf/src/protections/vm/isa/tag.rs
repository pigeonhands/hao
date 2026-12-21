//! Canonical opcode tag bytes, one per [`VmInstr`](super::VmInstr) variant.
//!
//! **Dense (0..N) in VmInstr declaration order**, because the
//! interpreter dispatches with a CIL `switch` on the tag: the jump table is one
//! entry per tag, so gaps would waste a table slot each. These are the canonical
//! values; a build remaps them per [`TagPermutation`](super::TagPermutation)
//! and the interpreter maps each fetched tag back through its `OpMap` before this switch.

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
