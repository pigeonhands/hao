//! `BitConverter`: scalars to and from their little-endian bytes.
//!
//! Every overload of a name maps to one catalog variant, so `GetBytes` reads
//! its source type from the call's parameter. A NaN bails wherever its bits
//! would be observed: the VM doesn't track NaN payloads.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::BitConverterMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

use super::integer::Kind;
use super::number::{Number, Scalar};

/// The scalar a `BitConverter.ToX(byte[], startIndex)` method reads.
fn target(m: BitConverterMethod) -> Option<Scalar> {
    use BitConverterMethod as B;
    Some(match m {
        B::ToBoolean => Scalar::Bool,
        B::ToChar => Scalar::Char,
        B::ToInt16 => Scalar::Int(Kind::I16),
        B::ToUInt16 => Scalar::Int(Kind::U16),
        B::ToInt32 => Scalar::Int(Kind::I32),
        B::ToUInt32 => Scalar::Int(Kind::U32),
        B::ToInt64 => Scalar::Int(Kind::I64),
        B::ToUInt64 => Scalar::Int(Kind::U64),
        B::ToSingle => Scalar::R4,
        B::ToDouble => Scalar::R8,
        _ => return None,
    })
}

pub(super) fn call(
    m: BitConverterMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use BitConverterMethod as B;
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        let to = target(m);
        let out = match (m, params.as_slice()) {
            (
                B::GetBytesI32
                | B::GetBytesI64
                | B::GetBytesBool
                | B::GetBytesChar
                | B::GetBytesI16
                | B::GetBytesF64
                | B::GetBytesU16
                | B::GetBytesU32
                | B::GetBytesU64
                | B::GetBytesF32,
                [ty],
            ) => {
                let ty = Scalar::of(ty)?;
                Value::byte_array(&bytes_of(ty, ty.read(&emu.pop())?)?)
            }
            // The `ReadOnlySpan<byte>` overloads bail.
            (_, [TypeSig::SzArray(_), index]) if to.is_some() && *index == TypeSig::INT32 => {
                let ty = to?;
                let args = emu.pop_many(2);
                let bytes = args[0].as_bytes()?;
                let start = usize::try_from(args[1].as_i32()?).ok()?;
                // A start past the end, or too few bytes after it, throws.
                from_bytes(ty, bytes.get(start..start.checked_add(width(ty))?)?)?
            }
            (
                B::ToStringBytes | B::ToStringRange | B::ToStringFrom,
                [TypeSig::SzArray(_), rest @ ..],
            ) if rest.len() <= 2 && rest.iter().all(|p| *p == TypeSig::INT32) => {
                let args = emu.pop_many(params.len());
                let bytes = args[0].as_bytes()?;
                let len = i64::try_from(bytes.len()).ok()?;
                let start = args.get(1).map_or(Some(0), |a| a.as_i64())?;
                let count = args.get(2).map_or(Some(len - start), |a| a.as_i64())?;
                Value::Str(hex_dashes(&bytes, start, count)?.into())
            }
            (B::DoubleToInt64Bits, [_]) => match emu.pop() {
                Value::F64(v, _) if !v.is_nan() => Value::I64(v.to_bits() as i64),
                _ => return None,
            },
            (B::SingleToInt32Bits, [_]) => match emu.pop() {
                Value::F64(v, _) if !v.is_nan() => Value::I32((v as f32).to_bits() as i32),
                _ => return None,
            },
            (B::Int64BitsToDouble, [_]) => {
                let v = f64::from_bits(emu.pop().as_i64()? as u64);
                Scalar::R8.float(v).filter(|_| !v.is_nan())?
            }
            (B::Int32BitsToSingle, [_]) => {
                let v = f32::from_bits(emu.pop().as_i32()? as u32);
                Scalar::R4.float(v.into()).filter(|_| !v.is_nan())?
            }
            _ => return None,
        };
        Some(Intrinsic::Value(out))
    })?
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
