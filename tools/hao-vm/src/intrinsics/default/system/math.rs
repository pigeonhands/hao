//! `Math`.
//!
//! Each overload of a name maps to one catalog variant, so the parameter types
//! of the call pick the operand type: `Max(uint, uint)` compares unsigned even
//! though both operands are an `I32` on the stack.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::MathMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

use super::super::write_ref;
use super::integer::Kind;
use super::number::{Number, Scalar};

pub(super) fn call(m: MathMethod, emu: &mut Emulator, callee: &MemberToken) -> Option<Intrinsic> {
    use MathMethod as M;
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        // Every overload's first parameter has the operand type; `decimal` and
        // `nint` ones aren't scalars here and bail.
        let ty = Scalar::of(params.first()?)?;
        let same_type = |count: usize| {
            params.len() == count && params.iter().all(|p| Scalar::of(p) == Some(ty))
        };
        let out = match m {
            M::MaxI32
            | M::MaxI64
            | M::MaxF64
            | M::MaxU32
            | M::MaxI8
            | M::MaxU8
            | M::MaxI16
            | M::MaxU16
            | M::MaxU64
            | M::MaxF32
            | M::MinI32
            | M::MinI64
            | M::MinF64
            | M::MinU32
            | M::MinI8
            | M::MinU8
            | M::MinI16
            | M::MinU16
            | M::MinU64
            | M::MinF32
                if same_type(2) =>
            {
                let args = emu.pop_many(2);
                let (a, b) = (ty.read(&args[0])?, ty.read(&args[1])?);
                extreme(
                    ty,
                    a,
                    b,
                    matches!(
                        m,
                        M::MaxI32
                            | M::MaxI64
                            | M::MaxF64
                            | M::MaxU32
                            | M::MaxI8
                            | M::MaxU8
                            | M::MaxI16
                            | M::MaxU16
                            | M::MaxU64
                            | M::MaxF32
                    ),
                )?
            }
            M::AbsI32 | M::AbsI64 | M::AbsF64 | M::AbsI8 | M::AbsI16 | M::AbsF32
                if same_type(1) =>
            {
                match (ty, ty.read(&emu.pop())?) {
                    // `Abs(int.MinValue)` throws OverflowException.
                    (Scalar::Int(kind), Number::Int(n)) if kind.signed() && n != kind.range().0 => {
                        kind.value(n.abs())
                    }
                    (_, Number::Float(v)) => ty.float(v.abs())?,
                    _ => return None,
                }
            }
            M::SignI32 | M::SignF64 | M::SignI8 | M::SignI16 | M::SignI64 | M::SignF32
                if same_type(1) =>
            {
                let sign = match ty.read(&emu.pop())? {
                    Number::Int(n) => n.signum() as i32,
                    // `Sign(NaN)` throws ArithmeticException.
                    Number::Float(v) if v.is_nan() => return None,
                    Number::Float(v) => (v > 0.0) as i32 - (v < 0.0) as i32,
                };
                Value::I32(sign)
            }
            M::ClampI32
            | M::ClampF64
            | M::ClampI8
            | M::ClampU8
            | M::ClampI16
            | M::ClampU16
            | M::ClampU32
            | M::ClampI64
            | M::ClampU64
            | M::ClampF32
                if same_type(3) =>
            {
                let args = emu.pop_many(3);
                let [value, min, max] = [0, 1, 2].map(|i| ty.read(&args[i]));
                clamp(ty, value?, min?, max?)?
            }
            M::DivRemI32 | M::DivRemI64 => div_rem(emu, params)?,
            M::BigMul if same_type(2) && ty == Scalar::Int(Kind::I32) => {
                let args = emu.pop_many(2);
                Value::I64(i64::from(args[0].as_i32()?) * i64::from(args[1].as_i32()?))
            }
            M::Floor | M::Ceiling | M::Truncate | M::Sqrt if same_type(1) && ty == Scalar::R8 => {
                let Number::Float(v) = ty.read(&emu.pop())? else {
                    return None;
                };
                ty.float(match m {
                    M::Floor => v.floor(),
                    M::Ceiling => v.ceil(),
                    M::Truncate => v.trunc(),
                    _ => v.sqrt(),
                })?
            }
            M::Round | M::RoundDigits | M::RoundMode | M::RoundDigitsMode if ty == Scalar::R8 => {
                round(emu, params)?
            }
            M::Pow if same_type(2) && ty == Scalar::R8 => {
                let args = emu.pop_many(2);
                let (Number::Float(x), Number::Float(y)) = (ty.read(&args[0])?, ty.read(&args[1])?)
                else {
                    return None;
                };
                ty.float(exact_pow(x, y)?)?
            }
            _ => return None,
        };
        emu.push(out);
        Some(Intrinsic::Applied)
    })?
}

/// `Max`/`Min`. A NaN operand makes the result NaN. On `0.0` against `-0.0`
/// .NET Framework returns the second operand and .NET Core the signed
/// maximum/minimum, so that pairing bails.
fn extreme(ty: Scalar, a: Number, b: Number, max: bool) -> Option<Value> {
    match (ty, a, b) {
        (Scalar::Int(kind), Number::Int(a), Number::Int(b)) => {
            Some(kind.value(if max { a.max(b) } else { a.min(b) }))
        }
        (_, Number::Float(a), Number::Float(b)) => {
            if a.is_nan() || b.is_nan() {
                return ty.float(f64::NAN);
            }
            if a == b && a.is_sign_negative() != b.is_sign_negative() {
                return None;
            }
            ty.float(if (a > b) == max { a } else { b })
        }
        _ => None,
    }
}

/// `Clamp(value, min, max)`: `min > max` throws ArgumentException.
fn clamp(ty: Scalar, value: Number, min: Number, max: Number) -> Option<Value> {
    match (ty, value, min, max) {
        (Scalar::Int(kind), Number::Int(v), Number::Int(lo), Number::Int(hi)) if lo <= hi => {
            Some(kind.value(v.clamp(lo, hi)))
        }
        (_, Number::Float(v), Number::Float(lo), Number::Float(hi))
            if lo.partial_cmp(&hi) != Some(std::cmp::Ordering::Greater) =>
        {
            // As written in .NET, so a NaN bound or value passes through.
            ty.float(if v < lo {
                lo
            } else if v > hi {
                hi
            } else {
                v
            })
        }
        _ => None,
    }
}

/// `DivRem(a, b, out remainder)`, returning the quotient.
fn div_rem(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let [a_ty, b_ty, TypeSig::ByRef(_)] = params else {
        return None;
    };
    let kind = match (Scalar::of(a_ty)?, Scalar::of(b_ty)?) {
        (Scalar::Int(k @ (Kind::I32 | Kind::I64)), Scalar::Int(l)) if k == l => k,
        _ => return None,
    };
    let args = emu.pop_many(3);
    let a = kind.number(args[0].as_i64()?);
    let b = kind.number(args[1].as_i64()?);
    // Division by zero and `MinValue / -1` throw.
    if b == 0 || (a == kind.range().0 && b == -1) {
        return None;
    }
    write_ref(emu, &args[2], kind.value(a % b))?;
    Some(kind.value(a / b))
}

/// `Round(x)`, `Round(x, digits)`, `Round(x, mode)` and `Round(x, digits, mode)`.
fn round(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let shape: Vec<bool> = params[1..]
        .iter()
        .map(|p| match p {
            p if *p == TypeSig::INT32 => Some(true),
            TypeSig::ValueType(_) => Some(false),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let args = emu.pop_many(params.len());
    let (mut digits, mut mode) = (0, 0);
    for (is_digits, arg) in shape.iter().zip(&args[1..]) {
        if *is_digits {
            digits = arg.as_i32()?;
        } else {
            mode = arg.as_i32()?;
        }
    }
    let Value::F64(x, _) = args[0] else {
        return None;
    };
    Scalar::R8.float(round_digits(x, digits, mode)?)
}

/// Rounds `x` to `digits` decimals as .NET does: scale by a power of ten,
/// round under the `MidpointRounding` `mode`, scale back. `None` where .NET
/// throws (digits outside 0..=15, an unknown mode).
fn round_digits(x: f64, digits: i32, mode: i32) -> Option<f64> {
    const POWERS: [f64; 16] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    ];
    let power = *POWERS.get(usize::try_from(digits).ok()?)?;
    if !(0..=4).contains(&mode) {
        return None;
    }
    // Every double from 1e16 up is already integral.
    if x.abs() >= 1e16 {
        return Some(x);
    }
    let scaled = x * power;
    let rounded = match mode {
        // ToEven
        0 => scaled.round_ties_even(),
        // AwayFromZero
        1 => {
            let whole = scaled.trunc();
            let fraction = scaled - whole;
            if fraction.abs() >= 0.5 {
                whole + fraction.signum()
            } else {
                whole
            }
        }
        // ToZero, ToNegativeInfinity, ToPositiveInfinity
        2 => scaled.trunc(),
        3 => scaled.floor(),
        _ => scaled.ceil(),
    };
    Some(rounded / power)
}

/// `Pow(x, y)` where the result is an integer computable exactly: a whole
/// `x` to a whole power `y >= 0` with a result within 2^53. The C runtime's
/// `pow` returns exact results there; elsewhere its last bit differs between
/// platforms.
fn exact_pow(x: f64, y: f64) -> Option<f64> {
    const EXACT: i128 = 1 << 53;
    if y == 0.0 {
        return Some(1.0);
    }
    // `-0.0` to an odd power is `-0.0`, which the integer product loses.
    if x.fract() != 0.0
        || y.fract() != 0.0
        || !(0.0..=64.0).contains(&y)
        || x.abs() > 1e16
        || (x == 0.0 && x.is_sign_negative())
    {
        return None;
    }
    let mut result: i128 = 1;
    for _ in 0..y as u32 {
        result = result.checked_mul(x as i128)?;
        if result.abs() > EXACT {
            return None;
        }
    }
    Some(result as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_to_digits_under_each_mode() {
        assert_eq!(round_digits(2.5, 0, 0), Some(2.0));
        assert_eq!(round_digits(2.5, 0, 1), Some(3.0));
        assert_eq!(round_digits(-2.5, 0, 1), Some(-3.0));
        assert_eq!(round_digits(1.235, 2, 1), Some(1.24));
        assert_eq!(round_digits(-1.239, 2, 2), Some(-1.23));
        assert_eq!(round_digits(1.231, 2, 4), Some(1.24));
        assert_eq!(round_digits(1.0, 16, 0), None);
        assert_eq!(round_digits(1.0, 0, 5), None);
    }

    #[test]
    fn pow_only_where_exact() {
        assert_eq!(exact_pow(2.0, 10.0), Some(1024.0));
        assert_eq!(exact_pow(-3.0, 3.0), Some(-27.0));
        assert_eq!(exact_pow(f64::NAN, 0.0), Some(1.0));
        assert_eq!(exact_pow(2.0, 0.5), None);
        assert_eq!(exact_pow(10.0, 17.0), None);
    }
}
