//! `System.Numerics.BitOperations`.

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::BitOperationsMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

use super::integer::Kind;
use super::number::Scalar;

pub(super) fn call(
    m: BitOperationsMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use BitOperationsMethod as B;
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        // The `nuint` overloads aren't scalars here and bail.
        let Some(Scalar::Int(kind)) = Scalar::of(params.first()?) else {
            return None;
        };
        if !matches!(kind, Kind::I32 | Kind::U32 | Kind::I64 | Kind::U64) {
            return None;
        }
        let args = emu.pop_many(params.len());
        let bits = kind.bits_of(args[0].as_i64()?);
        let width = kind.bits();
        // The value's bits in the high end of a u64, so counts read the same at
        // either width.
        let high = bits << (64 - width);
        let out = match m {
            B::PopCount | B::PopCountU64 => Value::I32(bits.count_ones() as i32),
            B::LeadingZeroCount | B::LeadingZeroCountU64 => {
                Value::I32(high.leading_zeros().min(width) as i32)
            }
            B::TrailingZeroCount | B::TrailingZeroCountU64 => {
                Value::I32(bits.trailing_zeros().min(width) as i32)
            }
            // `Log2(0)` is 0.
            B::Log2 | B::Log2U64 => {
                Value::I32((width - 1).saturating_sub(high.leading_zeros()) as i32)
            }
            B::RotateLeft | B::RotateLeftU64 | B::RotateRight | B::RotateRightU64 => {
                // The offset is masked to the width, so a negative one rotates the
                // other way.
                let offset = (args[1].as_i32()? as u32) & (width - 1);
                let offset = if matches!(m, B::RotateLeft | B::RotateLeftU64) {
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
            B::IsPow2 | B::IsPow2U32 | B::IsPow2I64 | B::IsPow2U64 => {
                let n = kind.number(bits as i64);
                Value::I32((n > 0 && n & (n - 1) == 0).into())
            }
        };
        emu.push(out);
        Some(Intrinsic::Applied)
    })?
}
