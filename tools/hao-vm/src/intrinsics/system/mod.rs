//! Core `System` intrinsics: `Math`, `Buffer`, `Array`, `String`, `Convert`,
//! `BitConverter`, `Object`, `Char` and the integer types.
//!
//! Where .NET overloads share a name, [`MemberToken::well_known_method`] collapses
//! them to one variant, so the operation is chosen here from the actual operand
//! types or argument count (see [`member_param_count`]).

use hao::dotnet::il::{Instruction, Operand};
use hao::prelude::well_known::{
    ArrayMethod, BitConverterMethod, BufferMethod, ByteMethod, CharMethod, ConvertMethod,
    EnumMethod, Int32Method, Int64Method, MathMethod, ObjectMethod, StringMethod, UInt32Method,
    WellKnownMethod,
};

use crate::emul::Emulator;
use crate::value::{FloatWidth, ObjectVirtual, Value};

use super::member_param_count;

mod array;
mod bitconverter;
mod buffer;
mod char;
mod convert;
mod integer;
mod math;
mod string;

use bitconverter::*;
use convert::*;
use math::*;
use string::*;
pub(crate) use string::{is_string_ctor, newobj_string};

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
    Buffer(buffer::Op),
    Array(array::Op),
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
    Char(char::Op),
    /// `ToString`/`Parse`/`TryParse` on an integer type.
    Integer(integer::Op),
    // --- Enum ---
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
    Some(Op::Buffer(buffer::recognize(m)))
}

pub(super) fn array(m: ArrayMethod) -> Option<Op> {
    Some(Op::Array(array::recognize(m)))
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

fn integer(kind: integer::Kind, member: integer::Member) -> Option<Op> {
    Some(Op::Integer(integer::Op { kind, member }))
}

pub(super) fn int32(m: Int32Method) -> Option<Op> {
    integer(integer::Kind::I32, integer::member_of!(Int32Method, m))
}

pub(super) fn int64(m: Int64Method) -> Option<Op> {
    integer(integer::Kind::I64, integer::member_of!(Int64Method, m))
}

pub(super) fn uint32(m: UInt32Method) -> Option<Op> {
    integer(integer::Kind::U32, integer::member_of!(UInt32Method, m))
}

pub(super) fn byte(m: ByteMethod) -> Option<Op> {
    integer(integer::Kind::U8, integer::member_of!(ByteMethod, m))
}

pub(super) fn char(m: CharMethod) -> Option<Op> {
    Some(Op::Char(char::recognize(m)))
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
        Op::Buffer(op) => buffer::apply(op, emu),
        Op::Array(op) => array::apply(op, emu, insn),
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
        Op::Integer(op) => integer::apply(op, emu, insn),
        Op::Char(op) => char::apply(op, emu, insn),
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
