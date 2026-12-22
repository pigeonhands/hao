//! Lifting a window of IL into the normal form.

use std::collections::BTreeMap;

use hao::dotnet::il::{Const, Instruction, OpCode, SlotAccess};
use hao::dotnet::signature::TypeSig;

use super::normal_form::{BitOp, Leaf, Lin};
use crate::engine::blocks::Blocks;

/// The kind of a liftable instruction (anything else bounds a window).
pub(super) enum Kind {
    Load(Leaf),
    Const(i32),
    Unary(OpCode),
    Binary(OpCode),
}

/// Which leaves hold an `int32`-like value (`int`, `uint`, and the narrower
/// integers, `char` and `bool`, which the evaluation stack widens to `int32`).
/// Only those may be lifted: the normal form is arithmetic mod 2³², which is
/// wrong for a `long` (whose re-emitted `* 2` would multiply it by an
/// `int32`), a native int, or a float (whose sums must not be reordered).
/// An argument of a method whose signature is unknown is not admitted.
pub(super) struct IntLeaves {
    args: Vec<bool>,
    locals: Vec<bool>,
}

impl IntLeaves {
    pub(super) fn of(blocks: &Blocks) -> Self {
        Self {
            args: blocks
                .arg_types
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(is_int32_like)
                .collect(),
            locals: blocks.locals.iter().map(is_int32_like).collect(),
        }
    }

    pub(super) fn admits(&self, leaf: &Leaf) -> bool {
        let slots = match leaf {
            Leaf::Arg(_) => &self.args,
            Leaf::Local(_) => &self.locals,
        };
        let (Leaf::Arg(i) | Leaf::Local(i)) = leaf;
        slots.get(*i as usize).copied().unwrap_or(false)
    }
}

/// Whether a value of type `ty` is an `int32` on the evaluation stack.
pub(super) fn is_int32_like(ty: &TypeSig) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    match ty {
        TypeSig::Primitive(p) => match p {
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => true,
            P::I8 | P::U8 | P::R4 | P::R8 | P::I | P::U => false,
            P::Void | P::String | P::Object | P::TypedByRef => false,
        },
        TypeSig::Modified { ty, .. } => is_int32_like(ty),
        // An enum's underlying type isn't known here; a struct, a reference, a
        // pointer or a generic parameter isn't an int32.
        _ => false,
    }
}

pub(super) fn classify(insn: &Instruction, leaves: &IntLeaves) -> Option<Kind> {
    use OpCode::*;
    if let Some(leaf) = leaf_of(insn) {
        return leaves.admits(&leaf).then_some(Kind::Load(leaf));
    }
    if let Some(Const::I4(v)) = insn.const_value() {
        return Some(Kind::Const(v));
    }
    match insn.opcode {
        Neg | Not => Some(Kind::Unary(insn.opcode)),
        Add | Sub | Mul | And | Or | Xor => Some(Kind::Binary(insn.opcode)),
        _ => None,
    }
}

pub(super) fn leaf_of(insn: &Instruction) -> Option<Leaf> {
    match (insn.arg_access(), insn.local_access()) {
        (Some((SlotAccess::Load, arg)), _) => Some(Leaf::Arg(arg)),
        (_, Some((SlotAccess::Load, local))) => Some(Leaf::Local(local)),
        _ => None,
    }
}

/// The net stack effect of a liftable kind: `(consumed, produced)`.
pub(super) fn stack_effect(kind: &Kind) -> (u32, u32) {
    match kind {
        Kind::Load(_) | Kind::Const(_) => (0, 1),
        Kind::Unary(_) => (1, 1),
        Kind::Binary(_) => (2, 1),
    }
}

/// The length of the maximal self-contained pure window starting at `code[0]`:
/// the longest prefix that is entirely liftable, never consumes a value from
/// below the window, and ends holding exactly one value. `0` if none.
pub(super) fn window_len(code: &[Instruction], leaves: &IntLeaves) -> usize {
    let mut depth: u32 = 0;
    let mut best = 0;
    for (k, insn) in code.iter().enumerate() {
        let Some(kind) = classify(insn, leaves) else {
            break;
        };
        let (consumed, produced) = stack_effect(&kind);
        if depth < consumed {
            break; // would consume a value produced before the window
        }
        depth = depth - consumed + produced;
        if depth == 1 {
            best = k + 1;
        }
    }
    best
}

/// Evaluates a validated single-value window into its normal form, substituting
/// any forwarded local (bound in `env`) with its symbolic value.
pub(super) fn lift(window: &[Instruction], env: &BTreeMap<u16, Lin>, leaves: &IntLeaves) -> Lin {
    let mut stack: Vec<Lin> = Vec::new();
    for insn in window {
        match classify(insn, leaves).expect("window is all liftable") {
            Kind::Load(Leaf::Local(i)) => {
                stack.push(
                    env.get(&i)
                        .cloned()
                        .unwrap_or_else(|| Lin::leaf(Leaf::Local(i))),
                );
            }
            Kind::Load(leaf) => stack.push(Lin::leaf(leaf)),
            Kind::Const(v) => stack.push(Lin::constant(v)),
            Kind::Unary(op) => {
                let a = stack.pop().expect("unary operand");
                stack.push(match op {
                    OpCode::Neg => a.scaled(-1),
                    OpCode::Not => a.scaled(-1).add(&Lin::constant(-1)), // ~a = -a - 1
                    _ => unreachable!(),
                });
            }
            Kind::Binary(op) => {
                let b = stack.pop().expect("rhs");
                let a = stack.pop().expect("lhs");
                stack.push(match op {
                    OpCode::Add => a.add(&b),
                    OpCode::Sub => a.add(&b.scaled(-1)),
                    OpCode::Mul => a.mul(b),
                    OpCode::And => a.bitop(BitOp::And, b),
                    OpCode::Or => a.bitop(BitOp::Or, b),
                    OpCode::Xor => a.bitop(BitOp::Xor, b),
                    _ => unreachable!(),
                });
            }
        }
    }
    debug_assert_eq!(stack.len(), 1, "window computes exactly one value");
    stack.pop().unwrap_or_default()
}
