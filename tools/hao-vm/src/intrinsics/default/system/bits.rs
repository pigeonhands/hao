//! `System.Numerics.BitOperations`.

use hao::dotnet::il::Instruction;
use hao::prelude::well_known::BitOperationsMethod;

use crate::emul::Emulator;
use crate::value::Value;

use super::super::callee_sig;
use super::integer::Kind;
use super::number::{pop_args, Scalar};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    PopCount,
    LeadingZeroCount,
    TrailingZeroCount,
    Log2,
    RotateLeft,
    RotateRight,
    IsPow2,
}

pub(super) fn recognize(m: BitOperationsMethod) -> Op {
    use BitOperationsMethod as B;
    match m {
        B::PopCount | B::PopCountU64 => Op::PopCount,
        B::LeadingZeroCount | B::LeadingZeroCountU64 => Op::LeadingZeroCount,
        B::TrailingZeroCount | B::TrailingZeroCountU64 => Op::TrailingZeroCount,
        B::Log2 | B::Log2U64 => Op::Log2,
        B::RotateLeft | B::RotateLeftU64 => Op::RotateLeft,
        B::RotateRight | B::RotateRightU64 => Op::RotateRight,
        B::IsPow2 => Op::IsPow2,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let params = callee_sig(insn)?.params;
    // The `nuint` overloads aren't scalars here and bail.
    let Some(Scalar::Int(kind)) = Scalar::of(params.first()?) else {
        return None;
    };
    if !matches!(kind, Kind::I32 | Kind::U32 | Kind::I64 | Kind::U64) {
        return None;
    }
    let args = pop_args(emu, params.len());
    let bits = kind.bits_of(args[0].as_i64()?);
    let width = kind.bits();
    // The value's bits in the high end of a u64, so counts read the same at
    // either width.
    let high = bits << (64 - width);
    let out = match (op, args.len()) {
        (Op::PopCount, 1) => Value::I32(bits.count_ones() as i32),
        (Op::LeadingZeroCount, 1) => Value::I32(high.leading_zeros().min(width) as i32),
        (Op::TrailingZeroCount, 1) => Value::I32(bits.trailing_zeros().min(width) as i32),
        // `Log2(0)` is 0.
        (Op::Log2, 1) => Value::I32((width - 1).saturating_sub(high.leading_zeros()) as i32),
        (Op::RotateLeft | Op::RotateRight, 2) => {
            // The offset is masked to the width, so a negative one rotates the
            // other way.
            let offset = (args[1].as_i32()? as u32) & (width - 1);
            let offset = if op == Op::RotateLeft {
                offset
            } else {
                (width - offset) & (width - 1)
            };
            let rotated = if width == 64 {
                bits.rotate_left(offset)
            } else {
                u64::from((bits as u32).rotate_left(offset))
            };
            kind.value(kind.number(rotated as i64))
        }
        (Op::IsPow2, 1) => {
            let n = kind.number(bits as i64);
            Value::I32((n > 0 && n & (n - 1) == 0).into())
        }
        _ => return None,
    };
    emu.push(out);
    Some(())
}
