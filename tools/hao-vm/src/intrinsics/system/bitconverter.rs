//! `BitConverter`: scalars to and from their little-endian bytes.
//!
//! Every overload of a name maps to one catalog variant, so `GetBytes` reads
//! its source type from the call's parameter. A NaN bails wherever its bits
//! would be observed: the VM doesn't track NaN payloads.

use hao::dotnet::il::Instruction;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::BitConverterMethod;

use crate::emul::Emulator;
use crate::value::Value;

use super::super::callee_sig;
use super::integer::Kind;
use super::number::{pop_args, Number, Scalar};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    GetBytes,
    /// `ToX(byte[], startIndex)`.
    To(Scalar),
    ToString,
    DoubleToInt64Bits,
    Int64BitsToDouble,
    SingleToInt32Bits,
    Int32BitsToSingle,
}

pub(super) fn recognize(m: BitConverterMethod) -> Op {
    use BitConverterMethod as B;
    match m {
        B::GetBytesI32
        | B::GetBytesI64
        | B::GetBytesBool
        | B::GetBytesChar
        | B::GetBytesI16
        | B::GetBytesF64 => Op::GetBytes,
        B::ToBoolean => Op::To(Scalar::Bool),
        B::ToChar => Op::To(Scalar::Char),
        B::ToInt16 => Op::To(Scalar::Int(Kind::I16)),
        B::ToUInt16 => Op::To(Scalar::Int(Kind::U16)),
        B::ToInt32 => Op::To(Scalar::Int(Kind::I32)),
        B::ToUInt32 => Op::To(Scalar::Int(Kind::U32)),
        B::ToInt64 => Op::To(Scalar::Int(Kind::I64)),
        B::ToUInt64 => Op::To(Scalar::Int(Kind::U64)),
        B::ToSingle => Op::To(Scalar::R4),
        B::ToDouble => Op::To(Scalar::R8),
        B::ToStringBytes | B::ToStringRange => Op::ToString,
        B::DoubleToInt64Bits => Op::DoubleToInt64Bits,
        B::Int64BitsToDouble => Op::Int64BitsToDouble,
        B::SingleToInt32Bits => Op::SingleToInt32Bits,
        B::Int32BitsToSingle => Op::Int32BitsToSingle,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let params = callee_sig(insn)?.params;
    let out = match (op, params.as_slice()) {
        (Op::GetBytes, [ty]) => {
            let ty = Scalar::of(ty)?;
            Value::byte_array(&bytes_of(ty, ty.read(&emu.pop())?)?)
        }
        // The `ReadOnlySpan<byte>` overloads bail.
        (Op::To(ty), [TypeSig::SzArray(_), index]) if *index == TypeSig::INT32 => {
            let args = pop_args(emu, 2);
            let bytes = args[0].as_bytes()?;
            let start = usize::try_from(args[1].as_i32()?).ok()?;
            // A start past the end, or too few bytes after it, throws.
            from_bytes(ty, bytes.get(start..start.checked_add(width(ty))?)?)?
        }
        (Op::ToString, [TypeSig::SzArray(_), rest @ ..])
            if rest.len() <= 2 && rest.iter().all(|p| *p == TypeSig::INT32) =>
        {
            let args = pop_args(emu, params.len());
            let bytes = args[0].as_bytes()?;
            let len = i64::try_from(bytes.len()).ok()?;
            let start = args.get(1).map_or(Some(0), |a| a.as_i64())?;
            let count = args.get(2).map_or(Some(len - start), |a| a.as_i64())?;
            Value::Str(hex_dashes(&bytes, start, count)?)
        }
        (Op::DoubleToInt64Bits, [_]) => match emu.pop() {
            Value::F64(v, _) if !v.is_nan() => Value::I64(v.to_bits() as i64),
            _ => return None,
        },
        (Op::SingleToInt32Bits, [_]) => match emu.pop() {
            Value::F64(v, _) if !v.is_nan() => Value::I32((v as f32).to_bits() as i32),
            _ => return None,
        },
        (Op::Int64BitsToDouble, [_]) => {
            let v = f64::from_bits(emu.pop().as_i64()? as u64);
            Scalar::R8.float(v).filter(|_| !v.is_nan())?
        }
        (Op::Int32BitsToSingle, [_]) => {
            let v = f32::from_bits(emu.pop().as_i32()? as u32);
            Scalar::R4.float(v.into()).filter(|_| !v.is_nan())?
        }
        _ => return None,
    };
    emu.push(out);
    Some(())
}

/// How many bytes a scalar of `ty` occupies.
fn width(ty: Scalar) -> usize {
    match ty {
        Scalar::Bool => 1,
        Scalar::Char => 2,
        Scalar::Int(kind) => kind.bits() as usize / 8,
        Scalar::R4 => 4,
        Scalar::R8 => 8,
    }
}

/// The little-endian bytes of `number` as `ty`.
fn bytes_of(ty: Scalar, number: Number) -> Option<Vec<u8>> {
    let bits = match (ty, number) {
        (Scalar::R4, Number::Float(v)) if !v.is_nan() => u64::from((v as f32).to_bits()),
        (Scalar::R8, Number::Float(v)) if !v.is_nan() => v.to_bits(),
        // Two's complement bits; `width` keeps the low bytes.
        (Scalar::Bool | Scalar::Char | Scalar::Int(_), Number::Int(n)) => n as u64,
        _ => return None,
    };
    Some(bits.to_le_bytes()[..width(ty)].to_vec())
}

/// The scalar of type `ty` stored little-endian in `bytes`.
fn from_bytes(ty: Scalar, bytes: &[u8]) -> Option<Value> {
    let mut buf = [0u8; 8];
    buf[..bytes.len()].copy_from_slice(bytes);
    let bits = u64::from_le_bytes(buf);
    match ty {
        Scalar::Bool => Some(Value::I32((bits != 0).into())),
        Scalar::Char => Some(Value::I32(bits as i32)),
        Scalar::Int(kind) => Some(kind.value(kind.number(bits as i64))),
        Scalar::R4 => {
            let v = f32::from_bits(bits as u32);
            ty.float(v.into()).filter(|_| !v.is_nan())
        }
        Scalar::R8 => {
            let v = f64::from_bits(bits);
            ty.float(v).filter(|_| !v.is_nan())
        }
    }
}

/// `ToString(bytes, start, count)`: `"01-AB-FF"`. `None` where .NET throws on
/// the range.
fn hex_dashes(bytes: &[u8], start: i64, count: i64) -> Option<String> {
    let len = i64::try_from(bytes.len()).ok()?;
    if start < 0 || (start >= len && start > 0) || count < 0 || start > len - count {
        return None;
    }
    let range = usize::try_from(start).ok()?..usize::try_from(start + count).ok()?;
    let parts: Vec<String> = bytes[range].iter().map(|b| format!("{b:02X}")).collect();
    Some(parts.join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_dashes_follows_the_range_rules() {
        let bytes = [0x01, 0xAB, 0xFF];
        assert_eq!(hex_dashes(&bytes, 0, 3).as_deref(), Some("01-AB-FF"));
        assert_eq!(hex_dashes(&bytes, 1, 1).as_deref(), Some("AB"));
        assert_eq!(hex_dashes(&[], 0, 0).as_deref(), Some(""));
        // A start at the end throws unless the array is empty.
        assert_eq!(hex_dashes(&bytes, 3, 0), None);
        assert_eq!(hex_dashes(&bytes, 2, 2), None);
    }
}
