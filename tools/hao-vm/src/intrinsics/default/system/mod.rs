//! Core `System` intrinsics: `Math`, `Buffer`, `Array`, `String`, `Convert`,
//! `BitConverter`, `BitOperations`, `Object`, `Char` and the integer types.
//!
//! Where .NET overloads share a name, [`MemberToken::well_known_method`] collapses
//! them to one variant, so the operation is chosen here from the actual operand
//! types or argument count (see [`member_param_count`]).

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    ArrayMethod, BitConverterMethod, BitOperationsMethod, BufferMethod, ByteMethod, CharMethod,
    ConvertMethod, EnumMethod, Int32Method, Int64Method, MathMethod, ObjectMethod, StringMethod,
    UInt32Method,
};

use crate::emul::Emulator;
use crate::value::{ObjectVirtual, Value};

use super::member_param_count;

mod array;
mod bitconverter;
mod bits;
mod buffer;
mod char;
mod convert;
mod integer;
mod math;
mod number;
mod string;

pub(crate) use string::{is_string_ctor, newobj_string, pop_format_call};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Math(math::Op),
    Convert(convert::Op),
    BitConverter(bitconverter::Op),
    Bits(bits::Op),
    Buffer(buffer::Op),
    Array(array::Op),
    String(string::Op),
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
    Some(Op::Math(math::recognize(m)))
}

pub(super) fn bit_operations(m: BitOperationsMethod) -> Option<Op> {
    Some(Op::Bits(bits::recognize(m)))
}

pub(super) fn buffer(m: BufferMethod) -> Option<Op> {
    Some(Op::Buffer(buffer::recognize(m)))
}

pub(super) fn array(m: ArrayMethod) -> Option<Op> {
    Some(Op::Array(array::recognize(m)))
}

pub(super) fn string(m: StringMethod) -> Option<Op> {
    Some(Op::String(string::recognize(m)?))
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
    Some(Op::Convert(convert::recognize(m)))
}

pub(super) fn bitconverter(m: BitConverterMethod) -> Option<Op> {
    Some(Op::BitConverter(bitconverter::recognize(m)))
}

pub(super) fn apply(op: Op, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    match op {
        Op::Math(op) => math::apply(op, emu, callee),
        Op::Convert(op) => convert::apply(op, emu, callee),
        Op::BitConverter(op) => bitconverter::apply(op, emu, callee),
        Op::Bits(op) => bits::apply(op, emu, callee),
        Op::Buffer(op) => buffer::apply(op, emu),
        Op::Array(op) => array::apply(op, emu, callee),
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
                boxed @ Value::Boxed(_) => {
                    super::render::render_object(&boxed).map_or(Value::Unknown, Value::Str)
                }
                Value::I32(n) => Value::Str(n.to_string()),
                Value::I64(n) => Value::Str(n.to_string()),
                Value::F64(n, _) => Value::Str(n.to_string()),
                _ => Value::Unknown,
            };
            emu.push(text);
            Some(())
        }
        Op::Integer(op) => integer::apply(op, emu, callee),
        Op::Char(op) => char::apply(op, emu, callee),
        Op::EnumHasFlag => {
            // HasFlag(flag): (this & flag) == flag. Enum values model as integers.
            let flag = emu.pop().as_i64()?;
            let this = emu.pop().as_i64()?;
            emu.push(Value::I32(((this & flag) == flag) as i32));
            Some(())
        }
        Op::String(op) => string::apply(op, emu, callee),
    }
}
