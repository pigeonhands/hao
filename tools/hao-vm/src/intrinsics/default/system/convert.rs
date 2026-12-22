//! `Convert`, including base64.
//!
//! The method name gives the target type and the call's parameter types the
//! source: `ToInt32(double)` rounds half to even, `ToInt32(string)` parses,
//! `ToInt32(string, 16)` reads hex bits, `ToDouble(string)` parses as
//! `Double.Parse` does. Out-of-range values, bad text and
//! the conversions .NET rejects (`ToChar(double)`) bail where .NET throws.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ConvertMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{BoxedType, FloatWidth, Value};

use super::super::render::render;
use super::boolean::parse_boolean;
use super::float::parse_float;
use super::integer::{parse_integer, Kind, NumberStyles};
use super::number::{Number, Scalar};

/// The scalar a `Convert.ToX` method converts to, named by the method; the
/// overload's parameter types give the source.
fn target(m: ConvertMethod) -> Option<Scalar> {
    let int = Scalar::Int;
    Some(match m.method_name() {
        "ToBoolean" => Scalar::Bool,
        "ToChar" => Scalar::Char,
        "ToSByte" => int(Kind::I8),
        "ToByte" => int(Kind::U8),
        "ToInt16" => int(Kind::I16),
        "ToUInt16" => int(Kind::U16),
        "ToInt32" => int(Kind::I32),
        "ToUInt32" => int(Kind::U32),
        "ToInt64" => int(Kind::I64),
        "ToUInt64" => int(Kind::U64),
        "ToSingle" => Scalar::R4,
        "ToDouble" => Scalar::R8,
        _ => return None,
    })
}

pub(super) fn call(
    m: ConvertMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use ConvertMethod as C;
    let out = match m {
        _ if m.method_name() == "ToString" => to_string(emu, callee)?,
        C::FromBase64String => {
            let text = emu.pop();
            Value::byte_array(&base64_decode(&text.as_str()?.to_string()?)?)
        }
        C::ToBase64String => Value::Str(base64_encode(&emu.pop().as_bytes()?).into()),
        // `ToBase64String(bytes, offset, length)`: a range of the array. A
        // range outside it throws.
        C::ToBase64StringRange => {
            let args = emu.pop_many(3);
            let bytes = args[0].as_bytes()?;
            Value::Str(base64_encode(bytes.get(range(&args[1], &args[2])?)?).into())
        }
        // `FromBase64CharArray(chars, offset, length)`: a range of a `char[]`
        // decoded as `FromBase64String` decodes text.
        C::FromBase64CharArray => {
            let args = emu.pop_many(3);
            let units = char_units(&args[0])?;
            let text = String::from_utf16(units.get(range(&args[1], &args[2])?)?).ok()?;
            Value::byte_array(&base64_decode(&text)?)
        }
        _ => match target(m) {
            Some(target) => convert(target, emu, callee)?,
            None => return Some(Intrinsic::Unhandled),
        },
    };
    Some(Intrinsic::Value(out))
}

/// `offset..offset + length` from two `int` arguments; `None` for a negative
/// one.
fn range(offset: &Value, length: &Value) -> Option<std::ops::Range<usize>> {
    let offset = usize::try_from(offset.as_i32()?).ok()?;
    let length = usize::try_from(length.as_i32()?).ok()?;
    Some(offset..offset.checked_add(length)?)
}

/// The UTF-16 code units of a `char[]` whose elements are all known.
fn char_units(value: &Value) -> Option<Vec<u16>> {
    match value {
        Value::Array(array) => array
            .borrow()
            .iter()
            .map(|unit| u16::try_from(unit.as_i32()?).ok())
            .collect(),
        _ => None,
    }
}

/// The parameter types with a trailing `IFormatProvider` dropped: conversions
/// follow the invariant culture.
fn source_params(params: &[TypeSig]) -> &[TypeSig] {
    match params {
        [source, TypeSig::Class(_)] => std::slice::from_ref(source),
        all => all,
    }
}

fn to_string(emu: &mut Emulator, callee: &MemberToken) -> Option<Value> {
    callee.with_method_sig(|sig| {
        let params = source_params(&sig.params);
        if params.len() != sig.params.len() {
            emu.pop();
        }
        match params {
            // `ToString((string)null)` is null; `ToString((object)null)` is "".
            [ty] if *ty == TypeSig::STRING => match emu.pop() {
                v @ (Value::Str(_) | Value::Null) => Some(v),
                _ => None,
            },
            [ty] => Some(Value::Str(render(&emu.pop(), ty)?)),
            // `ToString(value, toBase)`.
            [ty, base] if *base == TypeSig::INT32 => {
                let Some(Scalar::Int(kind)) = Scalar::of(ty) else {
                    return None;
                };
                let args = emu.pop_many(2);
                let raw = args[0].as_i64()?;
                Some(Value::Str(to_base(kind, raw, args[1].as_i32()?)?.into()))
            }
            _ => None,
        }
    })?
}

/// `value` in base 2, 8, 10 or 16. Base 10 is the signed number; the others
/// write the type's two's complement bits, lowercase, without leading zeros.
fn to_base(kind: Kind, raw: i64, base: i32) -> Option<String> {
    let bits = kind.bits_of(raw);
    Some(match base {
        2 => format!("{bits:b}"),
        8 => format!("{bits:o}"),
        10 => kind.number(raw).to_string(),
        16 => format!("{bits:x}"),
        // ArgumentException
        _ => return None,
    })
}

/// `value`, of type `source`, converted to `target`.
fn from_scalar(target: Scalar, source: Scalar, value: &Value) -> Option<Value> {
    let number = source.read(value)?;
    // `char` converts only to and from integers.
    if matches!(source, Scalar::Bool | Scalar::R4 | Scalar::R8) && target == Scalar::Char
        || source == Scalar::Char && matches!(target, Scalar::Bool | Scalar::R4 | Scalar::R8)
    {
        return None;
    }
    // A `ulong` beyond 2^53 rounds when widened, and runtimes have disagreed
    // on that rounding.
    if source == Scalar::Int(Kind::U64)
        && matches!(target, Scalar::R4 | Scalar::R8)
        && matches!(number, Number::Int(n) if n > 1 << 53)
    {
        return None;
    }
    from_number(target, number)
}

fn convert(target: Scalar, emu: &mut Emulator, callee: &MemberToken) -> Option<Value> {
    callee.with_method_sig(|sig| {
        let params = source_params(&sig.params);
        if params.len() != sig.params.len() {
            emu.pop();
        }
        match params {
            [ty] if *ty == TypeSig::STRING || *ty == TypeSig::OBJECT => match emu.pop() {
                // `ToChar` takes a string of exactly one UTF-16 code unit.
                Value::Str(text) if target == Scalar::Char => match text.units() {
                    [unit] => Some(Value::I32((*unit).into())),
                    _ => None,
                },
                Value::Str(text) => from_text(target, &text.to_string()?),
                // A null string or object converts to zero/false; `ToChar(null)`
                // throws.
                Value::Null if target != Scalar::Char => from_number(target, Number::Int(0)),
                // A boxed primitive converts as its own type does.
                Value::Boxed(b) => match &b.ty {
                    BoxedType::Primitive(p) => {
                        from_scalar(target, Scalar::of(&TypeSig::Primitive(*p))?, &b.value)
                    }
                    // An enum converts as its underlying type.
                    BoxedType::ValueType(ty) => {
                        let primitive = crate::enums::underlying(ty)?;
                        from_scalar(
                            target,
                            Scalar::of(&TypeSig::Primitive(primitive))?,
                            &b.value,
                        )
                    }
                },
                _ => None,
            },
            [ty] => from_scalar(target, Scalar::of(ty)?, &emu.pop()),
            // `ToInt32(string, fromBase)` and `ToInt64(string, fromBase)`.
            [text, base] if *text == TypeSig::STRING && *base == TypeSig::INT32 => {
                let Scalar::Int(kind @ (Kind::I32 | Kind::I64)) = target else {
                    return None;
                };
                let args = emu.pop_many(2);
                let number = parse_radix(
                    &args[0].as_str()?.to_string()?,
                    args[1].as_i32()?,
                    kind.bits(),
                )?;
                kind.checked(number)
            }
            _ => None,
        }
    })?
}

/// A number converted to `target`, checked: out of range throws
/// OverflowException. A float rounds half to even first.
fn from_number(target: Scalar, number: Number) -> Option<Value> {
    match (target, number) {
        (Scalar::Bool, Number::Int(n)) => Some(Value::I32((n != 0).into())),
        (Scalar::Bool, Number::Float(v)) => Some(Value::I32((v != 0.0).into())),
        (Scalar::Char, Number::Int(n)) => Kind::U16.checked(n),
        (Scalar::Int(kind), Number::Int(n)) => kind.checked(n),
        (Scalar::Int(kind), Number::Float(v)) => {
            let rounded = v.round_ties_even();
            // NaN and infinities overflow; past 2^100 no target fits anyway.
            if !rounded.is_finite() || rounded.abs() > 1e30 {
                return None;
            }
            kind.checked(rounded as i128)
        }
        // Straight to `f32`: through `f64` first would round twice.
        (Scalar::R4, Number::Int(n)) => target.float(f64::from(n as f32)),
        (Scalar::R8, Number::Int(n)) => target.float(n as f64),
        (Scalar::R4 | Scalar::R8, Number::Float(v)) => target.float(v),
        _ => None,
    }
}

/// `text` converted to `target` as the `Convert.ToX(string)` overloads do.
fn from_text(target: Scalar, text: &str) -> Option<Value> {
    match target {
        Scalar::Int(kind) => kind.checked(parse_integer(kind, text, NumberStyles::INTEGER)?.ok()?),
        // `Boolean.Parse`; text that isn't a boolean throws.
        Scalar::Bool => Some(Value::I32(parse_boolean(text)?? as i32)),
        // `ToChar` reads the string's code units, before its text is needed.
        Scalar::Char => None,
        // `Double.Parse`/`Single.Parse` with their default styles.
        Scalar::R4 => float_from_text(FloatWidth::R4, text),
        Scalar::R8 => float_from_text(FloatWidth::R8, text),
    }
}

fn float_from_text(width: FloatWidth, text: &str) -> Option<Value> {
    let v = parse_float(width, text, NumberStyles::FLOAT_AND_THOUSANDS)?.ok()?;
    Some(Value::F64(v, width))
}

/// Parses `text` in base 2, 8, 10 or 16 as .NET's `Convert.ToInt32(string,
/// int)` family does: no white space, a `-` only in base 10, an optional `0x`
/// in base 16, and the other bases reading the type's bits (`"ffffffff"` is
/// -1). `None` where .NET throws.
fn parse_radix(text: &str, base: i32, bits: u32) -> Option<i128> {
    let radix = match base {
        2 | 8 | 10 | 16 => base as u32,
        _ => return None,
    };
    let mut rest = text;
    let negative = match rest.as_bytes().first()? {
        b'-' if radix == 10 => true,
        b'-' => return None,
        _ => false,
    };
    if negative || rest.starts_with('+') {
        rest = &rest[1..];
    }
    if radix == 16 && (rest.starts_with("0x") || rest.starts_with("0X")) && rest.len() > 2 {
        rest = &rest[2..];
    }
    if rest.is_empty() {
        return None;
    }
    let mut magnitude: u128 = 0;
    for c in rest.chars() {
        magnitude = magnitude * u128::from(radix) + u128::from(c.to_digit(radix)?);
        if magnitude >> bits != 0 {
            return None;
        }
    }
    let magnitude = magnitude as i128;
    let sign_bit = 1i128 << (bits - 1);
    Some(if radix == 10 {
        // Up to 2^(bits-1), which only `-` makes representable.
        match (negative, magnitude) {
            (true, m) if m <= sign_bit => -m,
            (false, m) if m < sign_bit => m,
            _ => return None,
        }
    } else if magnitude >= sign_bit {
        magnitude - (1i128 << bits)
    } else {
        magnitude
    })
}

// ------------------------------------------------------------- base64 --------

pub(super) const B64: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18 & 63) as usize] as char);
        out.push(B64[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// `Convert.FromBase64String`: `None` where .NET throws `FormatException`.
/// Spaces, tabs, CR and LF anywhere are ignored; the rest must be whole
/// four-character groups, with at most two `=` and only at the end.
pub(super) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = s
        .bytes()
        .filter(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n'))
        .collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let pad = clean.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return None;
    }
    let digits = &clean[..clean.len() - pad];
    if digits.contains(&b'=') {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for &c in chunk {
            n <<= 6;
            if c != b'=' {
                n |= val(c)?;
            }
        }
        out.extend_from_slice(&n.to_be_bytes()[1..]);
    }
    out.truncate(digits.len() * 3 / 4);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decoding_is_as_strict_as_dotnet() {
        assert_eq!(base64_decode("QUJD").as_deref(), Some(&b"ABC"[..]));
        assert_eq!(base64_decode("QUI=").as_deref(), Some(&b"AB"[..]));
        assert_eq!(base64_decode("QQ==").as_deref(), Some(&b"A"[..]));
        assert_eq!(base64_decode(" Q U\r\nI =\t").as_deref(), Some(&b"AB"[..]));
        assert_eq!(base64_decode("").as_deref(), Some(&b""[..]));
        // Not whole groups, padding in the middle, too much padding, or a
        // character outside the alphabet.
        for bad in [
            "QUI",
            "QQ",
            "Q",
            "QQ==QQ==",
            "Q===",
            "QU=I",
            "QUJ\u{c}D",
            "QU-D",
        ] {
            assert_eq!(base64_decode(bad), None, "{bad:?}");
        }
    }
}
