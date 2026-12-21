//! `System.Decimal`, held as [`BclValue::Decimal`]: its constructors,
//! operators, conversions, rounding, parsing and formatting, and the
//! `decimal` overloads of `Math`. The arithmetic keeps .NET's scales
//! (`1.10m + 2.205m` is `3.305`, `4.00m / 2` is `2.00`) and throws where .NET
//! throws: `OverflowException` past the range, `DivideByZeroException`.

use hao::prelude::well_known::{DecimalMethod, MathMethod, SystemType};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{FloatWidth, Value};
use crate::BclValue;

use super::super::{pop_deref, write_ref};
use super::value_struct::{boolean, double, run, string, Outcome, Shape};

mod convert;
mod parse;

const OVERFLOW: SystemType = SystemType::OverflowException;

/// The text `decimal.ToString()` gives: every digit of its scale, and no
/// sign on a zero.
pub(crate) fn to_string(number: &Decimal) -> String {
    if number.is_zero() {
        number.abs().to_string()
    } else {
        number.to_string()
    }
}

fn number(value: &Value) -> Option<Decimal> {
    match value {
        Value::Bcl(BclValue::Decimal(number)) => Some(*number),
        _ => None,
    }
}

fn decimal(number: Decimal) -> Outcome {
    Ok(Value::Bcl(BclValue::Decimal(number)))
}

/// A result that may overflow.
fn checked(number: Option<Decimal>) -> Outcome {
    number.map_or(Err(OVERFLOW), decimal)
}

/// `-1`, `0` or `1`, as `Compare` answers.
fn ordering(left: Decimal, right: Decimal) -> Outcome {
    Ok(Value::I32(left.cmp(&right) as i32))
}

/// `number` with at least `scale` places, as .NET keeps them (`0.0 + 1` is
/// `1.0`), where its integer still fits.
fn with_scale_at_least(number: Decimal, scale: u32) -> Decimal {
    let scale = scale.min(28);
    if number.scale() >= scale {
        return number;
    }
    let widened = number
        .mantissa()
        .checked_mul(10_i128.pow(scale - number.scale()))
        .and_then(|mantissa| Decimal::try_from_i128_with_scale(mantissa, scale).ok());
    widened.unwrap_or(number)
}

/// `number` without trailing zeros beyond `scale` places.
fn with_scale_at_most(number: Decimal, scale: u32) -> Decimal {
    let mut number = number;
    while number.scale() > scale && number.mantissa() % 10 == 0 {
        let mantissa = number.mantissa() / 10;
        number = Decimal::from_i128_with_scale(mantissa, number.scale() - 1);
    }
    number
}

/// `a + b`, `a - b`: the result has the larger scale of the two.
fn add(left: Decimal, right: Decimal, subtract: bool) -> Outcome {
    let sum = if subtract {
        left.checked_sub(right)
    } else {
        left.checked_add(right)
    };
    checked(sum.map(|sum| with_scale_at_least(sum, left.scale().max(right.scale()))))
}

/// `a * b`: a zero product keeps the scales' sum, up to 28.
fn multiply(left: Decimal, right: Decimal) -> Outcome {
    checked(left.checked_mul(right).map(|product| {
        if product.is_zero() {
            with_scale_at_least(product, left.scale() + right.scale())
        } else {
            product
        }
    }))
}

/// `a / b`, `a % b`: dividing by zero throws. An exact quotient has the
/// fewest places that hold it, but no fewer than `a`'s scale less `b`'s; a
/// zero remainder has the larger scale of the two.
fn divide(left: Decimal, right: Decimal, remainder: bool) -> Outcome {
    if right.is_zero() {
        return Err(SystemType::DivideByZeroException);
    }
    if remainder {
        let rest = left.checked_rem(right);
        return checked(rest.map(|rest| match rest.is_zero() {
            true => with_scale_at_least(rest, left.scale().max(right.scale())),
            false => rest,
        }));
    }
    let Some(quotient) = left.checked_div(right) else {
        return Err(OVERFLOW);
    };
    let least = left.scale().saturating_sub(right.scale());
    let shortest = with_scale_at_least(with_scale_at_most(quotient, least), least);
    let exact = shortest.checked_mul(right) == Some(left);
    decimal(if exact { shortest } else { quotient })
}

/// The integer part of `number`, toward zero.
fn integer(number: Decimal) -> i128 {
    let whole = number.trunc();
    whole.mantissa() / 10_i128.pow(whole.scale())
}

/// `number` converted to an integer type of range `min..=max`, truncated,
/// as `make` builds its value; out of range throws.
fn to_integer(number: Decimal, min: i128, max: i128, make: fn(i128) -> Value) -> Outcome {
    let whole = integer(number);
    if (min..=max).contains(&whole) {
        Ok(make(whole))
    } else {
        Err(OVERFLOW)
    }
}

/// .NET's `MidpointRounding`, or `ArgumentException`.
fn rounding(mode: i64) -> Result<RoundingStrategy, SystemType> {
    Ok(match mode {
        0 => RoundingStrategy::MidpointNearestEven,
        1 => RoundingStrategy::MidpointAwayFromZero,
        2 => RoundingStrategy::ToZero,
        3 => RoundingStrategy::ToNegativeInfinity,
        4 => RoundingStrategy::ToPositiveInfinity,
        _ => return Err(SystemType::ArgumentException),
    })
}

/// `decimal.Round(number, places, mode)`: places beyond 28 throw.
fn round(number: Decimal, places: i64, mode: i64) -> Outcome {
    if !(0..=28).contains(&places) {
        return Err(SystemType::ArgumentOutOfRangeException);
    }
    decimal(number.round_dp_with_strategy(places as u32, rounding(mode)?))
}

/// `Max` keeps the first of two equal numbers, `Min` the second.
fn larger(left: Decimal, right: Decimal) -> Decimal {
    if left >= right {
        left
    } else {
        right
    }
}

fn smaller(left: Decimal, right: Decimal) -> Decimal {
    if left < right {
        left
    } else {
        right
    }
}

/// `decimal.ToString(format)`: the general format; any other depends on
/// the culture, so the text isn't known.
fn formatted(number: Decimal, format: Option<&str>) -> Outcome {
    Ok(match format {
        None | Some("" | "G" | "g") => Value::Str(to_string(&number).into()),
        Some(_) => Value::Unknown,
    })
}

/// A `Decimal` member; `newobj` says a constructor runs as `newobj`.
pub(super) fn call(method: DecimalMethod, emu: &mut Emulator, newobj: bool) -> Option<Intrinsic> {
    use DecimalMethod as M;
    if method == M::TryParse {
        return try_parse(emu);
    }
    let shape = Shape {
        params: method.param_count() as usize,
        instance: method.is_instance(),
        constructor: method.method_name() == ".ctor",
        newobj,
    };
    run(emu, shape, |this, args| {
        let own = || number(this?);
        let arg = |index: usize| number(args.get(index)?);
        let int = |index: usize| args.get(index)?.as_i64();
        Some(match method {
            M::CtorI32 | M::FromI32 | M::FromI16 | M::FromI8 => decimal(Decimal::from(int(0)?)),
            M::FromU8 => decimal(Decimal::from(int(0)? as u8)),
            M::FromU16 | M::FromChar => decimal(Decimal::from(int(0)? as u16)),
            M::CtorU32 | M::FromU32 => decimal(Decimal::from(int(0)? as u32)),
            M::CtorI64 | M::FromI64 => decimal(Decimal::from(int(0)?)),
            M::CtorU64 | M::FromU64 => decimal(Decimal::from(int(0)? as u64)),
            M::CtorF64 | M::FromF64 => checked(convert::from_double(double(args.first()?)?, 15)),
            M::CtorF32 | M::FromF32 => checked(convert::from_double(double(args.first()?)?, 7)),
            M::CtorBits => {
                let Value::Array(array) = args.first()? else {
                    return match args.first()? {
                        Value::Null => Some(Err(SystemType::ArgumentNullException)),
                        _ => None,
                    };
                };
                let parts = array
                    .borrow()
                    .iter()
                    .map(Value::as_i32)
                    .collect::<Option<Vec<_>>>()?;
                match <[i32; 4]>::try_from(parts)
                    .ok()
                    .and_then(convert::from_bits)
                {
                    Some(number) => decimal(number),
                    None => Err(SystemType::ArgumentException),
                }
            }
            M::CtorParts => {
                let scale = int(4)? as u8;
                if scale > 28 {
                    Err(SystemType::ArgumentOutOfRangeException)
                } else {
                    let mut number = Decimal::from_parts(
                        int(0)? as u32,
                        int(1)? as u32,
                        int(2)? as u32,
                        false,
                        u32::from(scale),
                    );
                    // A zero keeps its sign, as .NET's does.
                    number.set_sign_negative(int(3)? != 0);
                    decimal(number)
                }
            }

            M::op_Addition | M::Add => add(arg(0)?, arg(1)?, false),
            M::op_Subtraction | M::Subtract => add(arg(0)?, arg(1)?, true),
            M::op_Multiply | M::Multiply => multiply(arg(0)?, arg(1)?),
            M::op_Division | M::Divide => divide(arg(0)?, arg(1)?, false),
            M::op_Modulus | M::Remainder => divide(arg(0)?, arg(1)?, true),
            M::op_UnaryNegation | M::Negate => decimal(-arg(0)?),
            M::op_UnaryPlus => decimal(arg(0)?),
            M::op_Increment => add(arg(0)?, Decimal::ONE, false),
            M::op_Decrement => add(arg(0)?, Decimal::ONE, true),
            M::op_Equality | M::EqualsStatic => boolean(arg(0)? == arg(1)?),
            M::op_Inequality => boolean(arg(0)? != arg(1)?),
            M::op_LessThan => boolean(arg(0)? < arg(1)?),
            M::op_LessThanOrEqual => boolean(arg(0)? <= arg(1)?),
            M::op_GreaterThan => boolean(arg(0)? > arg(1)?),
            M::op_GreaterThanOrEqual => boolean(arg(0)? >= arg(1)?),

            M::ToU8 => to_integer(arg(0)?, 0, 255, |n| Value::I32(n as i32)),
            M::ToI8 => to_integer(arg(0)?, -128, 127, |n| Value::I32(n as i32)),
            M::ToI16 => to_integer(arg(0)?, -32768, 32767, |n| Value::I32(n as i32)),
            M::ToU16 | M::ToChar => to_integer(arg(0)?, 0, 65535, |n| Value::I32(n as i32)),
            M::ToI32 | M::ToInt32 => to_integer(arg(0)?, i32::MIN.into(), i32::MAX.into(), |n| {
                Value::I32(n as i32)
            }),
            M::ToU32 => to_integer(arg(0)?, 0, u32::MAX.into(), |n| Value::I32(n as u32 as i32)),
            M::ToI64 | M::ToInt64 => to_integer(arg(0)?, i64::MIN.into(), i64::MAX.into(), |n| {
                Value::I64(n as i64)
            }),
            M::ToU64 => to_integer(arg(0)?, 0, u64::MAX.into(), |n| Value::I64(n as u64 as i64)),
            M::ToF64 | M::ToDouble => Ok(Value::F64(convert::to_double(&arg(0)?), FloatWidth::R8)),
            M::ToF32 | M::ToSingle => Ok(Value::F64(
                f64::from(convert::to_double(&arg(0)?) as f32),
                FloatWidth::R4,
            )),

            M::Abs => decimal(arg(0)?.abs()),
            M::Max => decimal(larger(arg(0)?, arg(1)?)),
            M::Min => decimal(smaller(arg(0)?, arg(1)?)),
            M::Round => round(arg(0)?, 0, 0),
            M::RoundDigits => round(arg(0)?, int(1)?, 0),
            M::RoundMode => round(arg(0)?, 0, int(1)?),
            M::RoundDigitsMode => round(arg(0)?, int(1)?, int(2)?),
            M::Truncate => decimal(arg(0)?.trunc()),
            M::Floor => decimal(arg(0)?.floor()),
            M::Ceiling => decimal(arg(0)?.ceil()),
            M::Compare => ordering(arg(0)?, arg(1)?),
            M::Equals => boolean(own()? == arg(0)?),
            M::EqualsObject => match args.first()? {
                Value::Boxed(boxed) => boolean(number(&boxed.value) == Some(own()?)),
                Value::Null | Value::Object(_) | Value::Str(_) | Value::Array(_) => boolean(false),
                _ => return None,
            },
            M::CompareTo => ordering(own()?, arg(0)?),
            M::CompareToObject => match args.first()? {
                Value::Null => Ok(Value::I32(1)),
                Value::Boxed(boxed) => match number(&boxed.value) {
                    Some(other) => ordering(own()?, other),
                    None => Err(SystemType::ArgumentException),
                },
                _ => Err(SystemType::ArgumentException),
            },
            M::GetHashCode => Ok(Value::I32(convert::hash(&own()?))),
            M::GetBits => {
                let parts = convert::bits(&arg(0)?).map(Value::I32).to_vec();
                Ok(Value::array(None, parts))
            }

            M::Parse | M::ParseProvider => match string(args.first()?)? {
                None => Err(SystemType::ArgumentNullException),
                Some(text) => match parse::parse(&text) {
                    Ok(number) => decimal(number),
                    Err(parse::ParseFailure::Format) => Err(SystemType::FormatException),
                    Err(parse::ParseFailure::Overflow) => Err(OVERFLOW),
                },
            },
            M::TryParse => unreachable!("handled before"),
            M::ToString | M::ToStringProvider => formatted(own()?, None),
            M::ToStringFormat | M::ToStringFormatProvider => {
                formatted(own()?, string(args.first()?)?.as_deref())
            }
        })
    })
}

/// `decimal.TryParse(text, out result)`: writes the number, or zero, and
/// answers whether the text was one.
fn try_parse(emu: &mut Emulator) -> Option<Intrinsic> {
    let out = emu.pop();
    let (parsed, written) = match pop_deref(emu) {
        Value::Str(text) => match parse::parse(&text.to_string()?) {
            Ok(number) => (Value::I32(1), Value::Bcl(BclValue::Decimal(number))),
            Err(_) => (Value::I32(0), Value::Bcl(BclValue::Decimal(Decimal::ZERO))),
        },
        Value::Null => (Value::I32(0), Value::Bcl(BclValue::Decimal(Decimal::ZERO))),
        Value::Unknown => (Value::Unknown, Value::Unknown),
        _ => return None,
    };
    write_ref(emu, &out, written)?;
    Some(Intrinsic::Value(parsed))
}

/// A `Math` member's `decimal` overload, or `None` for another overload.
pub(super) fn math(method: MathMethod, emu: &mut Emulator) -> Option<Option<Intrinsic>> {
    use MathMethod as M;
    let forwarded = match method {
        M::MinDecimal => DecimalMethod::Min,
        M::MaxDecimal => DecimalMethod::Max,
        M::AbsDecimal => DecimalMethod::Abs,
        M::RoundDecimal => DecimalMethod::Round,
        M::RoundDecimalDigits => DecimalMethod::RoundDigits,
        M::RoundDecimalMode => DecimalMethod::RoundMode,
        M::RoundDecimalDigitsMode => DecimalMethod::RoundDigitsMode,
        M::FloorDecimal => DecimalMethod::Floor,
        M::CeilingDecimal => DecimalMethod::Ceiling,
        M::TruncateDecimal => DecimalMethod::Truncate,
        M::SignDecimal | M::ClampDecimal => return Some(math_only(method, emu)),
        _ => return None,
    };
    Some(call(forwarded, emu, false))
}

/// `Math.Sign(decimal)` and `Math.Clamp(decimal, …)`, which `Decimal`
/// doesn't declare.
fn math_only(method: MathMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    let shape = Shape {
        params: if method == MathMethod::SignDecimal {
            1
        } else {
            3
        },
        instance: false,
        constructor: false,
        newobj: false,
    };
    run(emu, shape, |_, args| {
        let arg = |index: usize| number(args.get(index)?);
        Some(match method {
            MathMethod::SignDecimal => Ok(Value::I32(match arg(0)? {
                n if n.is_zero() => 0,
                n if n.is_sign_negative() => -1,
                _ => 1,
            })),
            _ => {
                let (value, min, max) = (arg(0)?, arg(1)?, arg(2)?);
                decimal(match () {
                    () if min > max => return Some(Err(SystemType::ArgumentException)),
                    () if value < min => min,
                    () if value > max => max,
                    () => value,
                })
            }
        })
    })
}
