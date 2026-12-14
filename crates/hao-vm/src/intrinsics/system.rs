//! Core `System` intrinsics: `Math`, `Buffer`, `String`, `Convert`,
//! `BitConverter`, `Object`.
//!
//! Where .NET overloads share a name, [`MemberToken::well_known_method`] collapses
//! them to one variant, so the operation is chosen here from the actual operand
//! types or argument count (see [`member_param_count`]).

use hao::dotnet::il::{Instruction, Operand};
use hao::prelude::well_known::{
    BitConverterMethod, BufferMethod, ConvertMethod, EnumMethod, Int32Method, MathMethod,
    ObjectMethod, StringMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::value::{FloatWidth, ObjectVirtual, Value};

use super::member_param_count;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    // --- Math (overloads resolved by operand type) ---
    MathMax,
    MathMin,
    MathAbs,
    MathSign,
    MathFloor,
    MathCeiling,
    MathRound,
    MathTruncate,
    MathSqrt,
    MathPow,
    // --- Buffer ---
    BlockCopy,
    // --- String ---
    Concat,
    IsNullOrEmpty,
    StrEquals,
    StrNotEquals,
    StrLength,
    StrChars,
    Substring,
    IndexOf,
    StartsWith,
    EndsWith,
    Trim,
    ToUpper,
    ToLower,
    Contains,
    Replace,
    Intern,
    ToCharArray,
    // --- Convert ---
    ToStringConv,
    ToInt32Conv,
    ToInt64Conv,
    ToBooleanConv,
    FromBase64,
    ToBase64,
    // --- BitConverter ---
    BcTo4Int,
    BcTo8Int,
    BcToSingle,
    BcToDouble,
    BcGetBytes,
    // --- Object ---
    BaseCtor,
    /// `Object.ToString()` (virtual) — dispatched to the receiver's modeled
    /// `ToString`.
    ObjectToString,
    // --- Int32 / Enum ---
    /// `Int32.ToString()` (and other integer `ToString()`).
    IntToString,
    /// `Enum.HasFlag(flag)`.
    EnumHasFlag,
}

pub(super) fn math(m: MathMethod) -> Option<Op> {
    Some(match m {
        MathMethod::MaxI32 => Op::MathMax,
        MathMethod::MinI32 => Op::MathMin,
        MathMethod::AbsI32 => Op::MathAbs,
        MathMethod::SignI32 => Op::MathSign,
        MathMethod::Floor => Op::MathFloor,
        MathMethod::Ceiling => Op::MathCeiling,
        MathMethod::Round => Op::MathRound,
        MathMethod::Truncate => Op::MathTruncate,
        MathMethod::Sqrt => Op::MathSqrt,
        MathMethod::Pow => Op::MathPow,
    })
}

pub(super) fn buffer(m: BufferMethod) -> Option<Op> {
    match m {
        BufferMethod::BlockCopy => Some(Op::BlockCopy),
        _ => None,
    }
}

pub(super) fn string(m: StringMethod) -> Option<Op> {
    use StringMethod as S;
    Some(match m {
        // `Concat`/`Substring` overloads collapse by name; arg count decides.
        S::Concat2 | S::Concat3 => Op::Concat,
        S::SubstringI32 | S::SubstringLen => Op::Substring,
        S::IsNullOrEmpty => Op::IsNullOrEmpty,
        S::EqualsStr | S::OpEquality => Op::StrEquals,
        S::OpInequality => Op::StrNotEquals,
        S::ToUpperInv => Op::ToUpper,
        S::ToLowerInv => Op::ToLower,
        S::GetLength => Op::StrLength,
        S::GetChars => Op::StrChars,
        S::IndexOfStr => Op::IndexOf,
        S::StartsWith => Op::StartsWith,
        S::EndsWith => Op::EndsWith,
        S::Trim => Op::Trim,
        S::ToUpper => Op::ToUpper,
        S::ToLower => Op::ToLower,
        S::ContainsStr => Op::Contains,
        S::ReplaceStr => Op::Replace,
        S::Intern => Op::Intern,
        S::ToCharArray | S::ToCharArrayRange => Op::ToCharArray,
        // The char[] ctors are handled on the `newobj` path (is_string_ctor).
        S::NewChars | S::NewCharsRange => return None,
        // String.Format needs format parsing we don't model.
        S::FormatObj => return None,
    })
}

pub(super) fn object(m: ObjectMethod) -> Option<Op> {
    match m {
        ObjectMethod::Ctor => Some(Op::BaseCtor),
        ObjectMethod::ToString => Some(Op::ObjectToString),
        _ => None,
    }
}

pub(super) fn int32(m: Int32Method) -> Option<Op> {
    match m {
        Int32Method::ToString => Some(Op::IntToString),
    }
}

pub(super) fn enum_method(m: EnumMethod) -> Option<Op> {
    match m {
        EnumMethod::HasFlag => Some(Op::EnumHasFlag),
    }
}

pub(super) fn convert(m: ConvertMethod) -> Option<Op> {
    Some(match m {
        ConvertMethod::ToStringObj => Op::ToStringConv,
        ConvertMethod::ToInt32Str => Op::ToInt32Conv,
        ConvertMethod::ToInt64Str => Op::ToInt64Conv,
        ConvertMethod::ToBooleanStr => Op::ToBooleanConv,
        ConvertMethod::FromBase64String => Op::FromBase64,
        ConvertMethod::ToBase64String => Op::ToBase64,
    })
}

pub(super) fn bitconverter(m: BitConverterMethod) -> Option<Op> {
    use BitConverterMethod as B;
    Some(match m {
        B::ToInt32 | B::ToUInt32 => Op::BcTo4Int,
        B::ToInt64 | B::ToUInt64 => Op::BcTo8Int,
        B::ToSingle => Op::BcToSingle,
        B::ToDouble => Op::BcToDouble,
        B::GetBytesI32 | B::GetBytesI64 => Op::BcGetBytes,
    })
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    match op {
        Op::MathMax
        | Op::MathMin
        | Op::MathAbs
        | Op::MathSign
        | Op::MathFloor
        | Op::MathCeiling
        | Op::MathRound
        | Op::MathTruncate
        | Op::MathSqrt
        | Op::MathPow => math_apply(op, emu),
        Op::BlockCopy => block_copy(emu),
        Op::BaseCtor => {
            emu.pop(); // the receiver; base ctor has no modeled effect
            Some(())
        }
        Op::ObjectToString => {
            // Virtual `ToString`: a modeled native object renders itself (e.g. a
            // StringBuilder's text), a scalar/string renders directly; anything
            // else folds to Unknown rather than bailing.
            let text = match emu.pop() {
                Value::Native(n) => n
                    .object_virtual(ObjectVirtual::ToString, &[])
                    .unwrap_or(Value::Unknown),
                Value::Str(s) => Value::Str(s),
                Value::I32(n) => Value::Str(n.to_string()),
                Value::I64(n) => Value::Str(n.to_string()),
                Value::F64(n, _) => Value::Str(n.to_string()),
                _ => Value::Unknown,
            };
            emu.push(text);
            Some(())
        }
        Op::FromBase64 | Op::ToBase64 => base64_apply(op, emu),
        Op::BcTo4Int | Op::BcTo8Int | Op::BcToSingle | Op::BcToDouble | Op::BcGetBytes => {
            bitconverter_apply(op, emu)
        }
        Op::ToStringConv | Op::ToInt32Conv | Op::ToInt64Conv | Op::ToBooleanConv => {
            convert_apply(op, emu)
        }
        Op::IntToString => {
            // The receiver is the int, or a managed pointer to it (`&int`, the
            // usual value-type instance-call form) — deref the local in that case.
            let recv = match emu.pop() {
                Value::LocalRef(slot) => emu.local(slot),
                other => other,
            };
            let s = match recv {
                Value::I32(n) => n.to_string(),
                Value::I64(n) => n.to_string(),
                _ => return None,
            };
            emu.push(Value::Str(s));
            Some(())
        }
        Op::EnumHasFlag => {
            // HasFlag(flag): (this & flag) == flag. Enum values model as integers.
            let flag = emu.pop().as_i64()?;
            let this = emu.pop().as_i64()?;
            emu.push(Value::I32(((this & flag) == flag) as i32));
            Some(())
        }
        _ => string_apply(op, emu, insn),
    }
}

// ---------------------------------------------------------------- Math -------

/// `self` as `f64` if it is a known number.
fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::F64(f, _) => Some(*f),
        Value::I32(n) => Some(*n as f64),
        Value::I64(n) => Some(*n as f64),
        _ => None,
    }
}

fn math_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // Binary min/max over whatever numeric type the operands carry.
        Op::MathMax | Op::MathMin => {
            let b = emu.pop();
            let a = emu.pop();
            let want_max = op == Op::MathMax;
            let out = match (&a, &b) {
                (Value::F64(..), _) | (_, Value::F64(..)) => {
                    let (x, y) = (as_f64(&a)?, as_f64(&b)?);
                    let w = match (&a, &b) {
                        (Value::F64(_, wa), Value::F64(_, wb)) => wa.join(*wb),
                        (Value::F64(_, w), _) | (_, Value::F64(_, w)) => *w,
                        _ => FloatWidth::R8,
                    };
                    Value::F64(if want_max { x.max(y) } else { x.min(y) }, w)
                }
                (Value::I64(_), _) | (_, Value::I64(_)) => {
                    let (x, y) = (a.as_i64()?, b.as_i64()?);
                    Value::I64(if want_max { x.max(y) } else { x.min(y) })
                }
                _ => {
                    let (x, y) = (a.as_i32()?, b.as_i32()?);
                    Value::I32(if want_max { x.max(y) } else { x.min(y) })
                }
            };
            emu.push(out);
        }
        Op::MathAbs => {
            let out = match emu.pop() {
                Value::F64(f, w) => Value::F64(f.abs(), w),
                Value::I64(n) => Value::I64(n.wrapping_abs()),
                v => Value::I32(v.as_i32()?.wrapping_abs()),
            };
            emu.push(out);
        }
        Op::MathSign => {
            let v = emu.pop();
            let s = match &v {
                Value::F64(f, _) => f.partial_cmp(&0.0)? as i32, // -1/0/1 via Ordering
                _ => v.as_i64()?.signum() as i32,
            };
            // `Ordering as i32` is -1/0/1 (Less/Equal/Greater), matching Sign.
            emu.push(Value::I32(s));
        }
        // Unary double functions.
        Op::MathFloor | Op::MathCeiling | Op::MathRound | Op::MathTruncate | Op::MathSqrt => {
            let x = as_f64(&emu.pop())?;
            let r = match op {
                Op::MathFloor => x.floor(),
                Op::MathCeiling => x.ceil(),
                // .NET Math.Round is banker's rounding (round half to even).
                Op::MathRound => x.round_ties_even(),
                Op::MathTruncate => x.trunc(),
                Op::MathSqrt => x.sqrt(),
                _ => unreachable!(),
            };
            emu.push(Value::F64(r, FloatWidth::R8));
        }
        Op::MathPow => {
            let y = as_f64(&emu.pop())?;
            let x = as_f64(&emu.pop())?;
            emu.push(Value::F64(x.powf(y), FloatWidth::R8));
        }
        _ => unreachable!(),
    }
    Some(())
}

// --------------------------------------------------------------- Buffer ------

/// `Buffer.BlockCopy(src, srcOffset, dst, dstOffset, count)`: copy `count`
/// elements from `src[srcOffset..]` into `dst[dstOffset..]` (our one-byte-per
/// -element model makes byte offsets element indices).
fn block_copy(emu: &mut Emulator) -> Option<()> {
    let count = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst = emu.pop();
    let src_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let src = emu.pop();
    let (Value::Array(dst), Value::Array(src)) = (dst, src) else {
        return None;
    };
    // Snapshot the source slice first, so a copy within one array (src == dst)
    // doesn't read values it has already overwritten.
    let slice: Vec<Value> = {
        let s = src.borrow();
        (0..count)
            .map(|k| s.get(src_off + k).cloned().unwrap_or(Value::I32(0)))
            .collect()
    };
    let mut d = dst.borrow_mut();
    for (k, v) in slice.into_iter().enumerate() {
        if let Some(slot) = d.get_mut(dst_off + k) {
            *slot = v;
        }
    }
    Some(())
}

// --------------------------------------------------------------- String ------

/// Pops a string receiver/argument, or `None` if it isn't a known string.
fn pop_str(emu: &mut Emulator) -> Option<String> {
    match emu.pop() {
        Value::Str(s) => Some(s),
        _ => None,
    }
}

fn string_apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    match op {
        Op::Concat => {
            // 2 or 3 strings, deepest-first on the stack.
            let n = member_param_count(insn).max(2);
            let mut parts = vec![String::new(); n];
            for slot in parts.iter_mut().rev() {
                *slot = pop_str(emu)?;
            }
            emu.push(Value::Str(parts.concat()));
        }
        Op::IsNullOrEmpty => {
            let empty = match emu.pop() {
                Value::Str(s) => s.is_empty(),
                Value::Null => true,
                _ => return None,
            };
            emu.push(Value::I32(empty as i32));
        }
        Op::StrEquals => {
            let other = pop_str(emu)?;
            let this = pop_str(emu)?;
            emu.push(Value::I32((this == other) as i32));
        }
        Op::StrNotEquals => {
            let other = pop_str(emu)?;
            let this = pop_str(emu)?;
            emu.push(Value::I32((this != other) as i32));
        }
        Op::StrLength => {
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.encode_utf16().count() as i32));
        }
        Op::StrChars => {
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.encode_utf16().nth(index)? as i32));
        }
        Op::Substring => {
            // Substring(start) or Substring(start, len); char-indexed.
            let len = if member_param_count(insn) >= 2 {
                Some(emu.pop().as_i32()?)
            } else {
                None
            };
            let start = usize::try_from(emu.pop().as_i32()?).ok()?;
            let s = pop_str(emu)?;
            let chars: Vec<char> = s.chars().collect();
            let end = match len {
                Some(l) => start + usize::try_from(l).ok()?,
                None => chars.len(),
            };
            emu.push(Value::Str(chars.get(start..end)?.iter().collect()));
        }
        Op::IndexOf => {
            let needle = pop_str(emu)?;
            let s = pop_str(emu)?;
            // Char index of the match, or -1.
            let idx = s
                .find(&needle)
                .map_or(-1, |byte| s[..byte].chars().count() as i32);
            emu.push(Value::I32(idx));
        }
        Op::StartsWith => {
            let p = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.starts_with(&p) as i32));
        }
        Op::EndsWith => {
            let p = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.ends_with(&p) as i32));
        }
        Op::Contains => {
            let needle = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.contains(&needle) as i32));
        }
        Op::Trim => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.trim().to_owned()));
        }
        Op::ToUpper => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.to_uppercase()));
        }
        Op::ToLower => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.to_lowercase()));
        }
        Op::Replace => {
            let to = pop_str(emu)?;
            let from = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.replace(&from, &to)));
        }
        // `string.Intern(s)` returns the same string: leave it on the stack.
        Op::Intern => {}
        Op::ToCharArray => {
            // ToCharArray() or ToCharArray(start, len); UTF-16 code units as a char[].
            let range = if member_param_count(insn) >= 2 {
                let len = emu.pop().as_i32()?;
                let start = emu.pop().as_i32()?;
                Some((start, len))
            } else {
                None
            };
            let units: Vec<Value> = pop_str(emu)?
                .encode_utf16()
                .map(|u| Value::I32(u as i32))
                .collect();
            let slice = match range {
                Some((s, l)) => {
                    let s = usize::try_from(s).ok()?;
                    units.get(s..s + usize::try_from(l).ok()?)?.to_vec()
                }
                None => units,
            };
            emu.push(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
                slice,
            ))));
        }
        _ => unreachable!(),
    }
    Some(())
}

/// Whether `insn` constructs a `String` from a `char[]` (`new String(char[])` or
/// `new String(char[], int, int)`). The overloads collapse by name, so both are
/// matched and the argument count decides.
pub(crate) fn is_string_ctor(insn: &Instruction) -> bool {
    use StringMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::String(S::NewChars | S::NewCharsRange))
        )
    )
}

/// Handles `newobj String(char[])` / `(char[], int, int)`: builds the string from
/// the array's UTF-16 code units (slicing for the range form). Pushes the string.
pub(crate) fn newobj_string(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let (start, len) = if member_param_count(insn) >= 3 {
        let len = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (Some(start), Some(len))
    } else {
        (None, None)
    };
    let array = match emu.pop() {
        Value::Array(a) => a,
        _ => return None,
    };
    let units: Vec<u16> = array
        .borrow()
        .iter()
        .map(|v| v.as_i32().unwrap_or(0) as u16)
        .collect();
    let slice = match (start, len) {
        (Some(s), Some(l)) => {
            let s = usize::try_from(s).ok()?;
            units.get(s..s + usize::try_from(l).ok()?)?
        }
        _ => &units,
    };
    emu.push(Value::Str(String::from_utf16_lossy(slice)));
    Some(())
}

// -------------------------------------------------------------- Convert ------

fn convert_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::ToStringConv => {
            let s = match emu.pop() {
                Value::Str(s) => s,
                Value::I32(n) => n.to_string(),
                Value::I64(n) => n.to_string(),
                Value::F64(f, _) => f.to_string(),
                _ => return None,
            };
            emu.push(Value::Str(s));
        }
        Op::ToInt32Conv => {
            let n: i32 = pop_str(emu)?.trim().parse().ok()?;
            emu.push(Value::I32(n));
        }
        Op::ToInt64Conv => {
            let n: i64 = pop_str(emu)?.trim().parse().ok()?;
            emu.push(Value::I64(n));
        }
        Op::ToBooleanConv => {
            let b = match pop_str(emu)?.trim().to_ascii_lowercase().as_str() {
                "true" => 1,
                "false" => 0,
                _ => return None,
            };
            emu.push(Value::I32(b));
        }
        _ => unreachable!(),
    }
    Some(())
}

fn base64_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::FromBase64 => {
            let bytes = base64_decode(&pop_str(emu)?)?;
            emu.push(bytes_to_array(&bytes));
        }
        Op::ToBase64 => {
            let bytes = array_bytes(&emu.pop())?;
            emu.push(Value::Str(base64_encode(&bytes)));
        }
        _ => unreachable!(),
    }
    Some(())
}

// --------------------------------------------------------- BitConverter ------

fn bitconverter_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::BcGetBytes => {
            // GetBytes(int) or GetBytes(long): little-endian bytes.
            let bytes = match emu.pop() {
                Value::I32(n) => n.to_le_bytes().to_vec(),
                Value::I64(n) => n.to_le_bytes().to_vec(),
                _ => return None,
            };
            emu.push(bytes_to_array(&bytes));
        }
        // To*(byte[], startIndex): read a little-endian scalar at the offset.
        _ => {
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let bytes = array_bytes(&emu.pop())?;
            let out = match op {
                Op::BcTo4Int => Value::I32(i32::from_le_bytes(le4(&bytes, offset)?)),
                Op::BcTo8Int => Value::I64(i64::from_le_bytes(le8(&bytes, offset)?)),
                Op::BcToSingle => Value::F64(
                    f32::from_le_bytes(le4(&bytes, offset)?) as f64,
                    FloatWidth::R4,
                ),
                Op::BcToDouble => {
                    Value::F64(f64::from_le_bytes(le8(&bytes, offset)?), FloatWidth::R8)
                }
                _ => unreachable!(),
            };
            emu.push(out);
        }
    }
    Some(())
}

fn le4(bytes: &[u8], offset: usize) -> Option<[u8; 4]> {
    bytes.get(offset..offset + 4)?.try_into().ok()
}

fn le8(bytes: &[u8], offset: usize) -> Option<[u8; 8]> {
    bytes.get(offset..offset + 8)?.try_into().ok()
}

// -------------------------------------------------- shared byte[] helpers ----

/// The low byte of each element of a byte-array value.
fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}

/// A `byte[]` [`Value`] from raw bytes (one `I32` element per byte).
fn bytes_to_array(bytes: &[u8]) -> Value {
    Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
        bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
    )))
}

// ------------------------------------------------------------- base64 --------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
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

fn base64_decode(s: &str) -> Option<Vec<u8>> {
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
    let clean: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut n = 0u32;
        let mut pad = 0;
        for i in 0..4 {
            n <<= 6;
            match chunk.get(i) {
                Some(b'=') | None => pad += 1,
                Some(&c) => n |= val(c)?,
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}
