//! Core `System` intrinsics: `Math`, `Buffer`, `Array`, `String`, `Convert`,
//! `BitConverter`, `Object`, `Char`, `Enum`, `Environment`, `Exception`,
//! `DateTime`, `TimeSpan`, `Boolean` and the integer and floating-point types,
//! plus `System.Numerics.BitOperations`. `IDisposable.Dispose` is
//! modeled by the collections module, with the enumerators it disposes.
//!
//! Overloads that share an implementation share an arm, which reads the call's
//! own parameter types or argument count (see [`member_param_count`]).

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    ByteMethod, DoubleMethod, EnumMethod, ExceptionMethod, Int16Method, Int32Method, Int64Method,
    ObjectMethod, SByteMethod, SingleMethod, UInt16Method, UInt32Method, UInt64Method,
    WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{FloatWidth, ObjectVirtual, Value};

use super::member_param_count;

mod array;
mod bitconverter;
mod bits;
mod boolean;
mod buffer;
mod char;
mod convert;
mod decimal;
mod delegate_members;
mod environment;
mod float;
mod guid;
mod integer;
mod math;
mod number;
mod string;
mod time;
mod type_members;
mod value_struct;

pub(crate) use float::format_float;
pub(crate) use guid::new_guid;
pub(crate) use string::{newobj_string, pop_format_call, replace_units};
pub(crate) use type_members::{activator, member_name};
pub(crate) use value_struct::render as render_value_struct;

/// A `newobj` of a `System` struct held by value (`new DateTime(…)`).
pub(super) fn construct(
    method: WellKnownMethod,
    emu: &mut Emulator,
    intrinsics: &DefaultIntrinsics,
) -> Option<Option<Intrinsic>> {
    Some(match method {
        WellKnownMethod::Decimal(m) => decimal::call(m, emu, true),
        WellKnownMethod::DateTime(m) => time::date_time::call(m, emu, true, intrinsics.env),
        WellKnownMethod::TimeSpan(m) => time::time_span::call(m, emu, true),
        WellKnownMethod::Guid(m) => guid::call(m, emu, true),
        _ => return None,
    })
}

/// A `System` (or `System.Numerics`) method.
pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    use integer::{member_of, Kind};
    use WellKnownMethod as W;
    let integer = |kind, member, emu: &mut Emulator| {
        integer::call(kind, member, emu, callee).map(|()| Intrinsic::Applied)
    };
    let float = |width, member, emu: &mut Emulator| {
        float::call(width, member, emu, callee).map(|()| Intrinsic::Applied)
    };
    match method {
        W::Math(m) => match decimal::math(m, emu) {
            Some(answer) => answer,
            None => math::call(m, emu, callee),
        },
        W::ArgIterator(m) => super::arg_iterator::call(m, emu),
        W::Environment(m) => Some(environment::call(m, intrinsics)),
        W::Exception(ExceptionMethod::GetMessage) => {
            super::exceptions::get_message(emu).map(|()| Intrinsic::Applied)
        }
        W::IDisposable(_) => super::collections::call(method, emu, callee),
        W::Convert(m) => convert::call(m, emu, callee),
        W::BitConverter(m) => bitconverter::call(m, emu, callee),
        W::BitOperations(m) => bits::call(m, emu, callee),
        W::Buffer(m) => buffer::call(m, emu),
        W::Array(m) => array::call(m, emu, callee),
        W::String(m) => string::call(m, emu, callee),
        W::Char(m) => char::call(m, emu, callee),
        W::Decimal(m) => decimal::call(m, emu, false),
        W::DateTime(m) => time::date_time::call(m, emu, false, intrinsics.env),
        W::TimeSpan(m) => time::time_span::call(m, emu, false),
        W::Guid(m) => guid::call(m, emu, false),
        W::Int32(m) => integer(Kind::I32, member_of!(Int32Method, m), emu),
        W::Int64(m) => integer(Kind::I64, member_of!(Int64Method, m), emu),
        W::UInt32(m) => integer(Kind::U32, member_of!(UInt32Method, m), emu),
        W::Byte(m) => integer(Kind::U8, member_of!(ByteMethod, m), emu),
        W::SByte(m) => integer(Kind::I8, member_of!(SByteMethod, m), emu),
        W::Int16(m) => integer(Kind::I16, member_of!(Int16Method, m), emu),
        W::UInt16(m) => integer(Kind::U16, member_of!(UInt16Method, m), emu),
        W::UInt64(m) => integer(Kind::U64, member_of!(UInt64Method, m), emu),
        W::Double(m) => float(FloatWidth::R8, float::member_of!(DoubleMethod, m), emu),
        W::Single(m) => float(FloatWidth::R4, float::member_of!(SingleMethod, m), emu),
        W::Boolean(m) => boolean::call(m, emu).map(|()| Intrinsic::Applied),
        W::Object(ObjectMethod::GetType) => type_members::get_type(emu),
        W::Type(m) => type_members::call(m, emu),
        W::Delegate(m) => delegate_members::call(m, emu),
        W::Object(ObjectMethod::Ctor) => {
            emu.pop(); // the receiver; the base constructor has no modeled effect
            Some(Intrinsic::Applied)
        }
        // Virtual `ToString`: a modeled native object renders itself (e.g. a
        // StringBuilder's text), a scalar/string renders directly; anything
        // else folds to Unknown rather than bailing.
        W::Object(ObjectMethod::ToString) => Some(Intrinsic::Value(match emu.pop() {
            Value::Native(n) => n
                .object_virtual(ObjectVirtual::ToString, &[])
                .unwrap_or(Value::Unknown),
            Value::Str(s) => Value::Str(s),
            boxed @ Value::Boxed(_) => {
                super::render::render_object(&boxed).map_or(Value::Unknown, Value::Str)
            }
            Value::I32(n) => Value::Str(n.to_string().into()),
            Value::I64(n) => Value::Str(n.to_string().into()),
            Value::F64(n, width) => float::format_float(width, n, "")
                .map_or(Value::Unknown, |text| Value::Str(text.into())),
            Value::Bcl(value) => {
                value_struct::render(&value).map_or(Value::Unknown, |text| Value::Str(text.into()))
            }
            Value::Type(ty) => ty
                .to_text()
                .map_or(Value::Unknown, |text| Value::Str(text.into())),
            _ => Value::Unknown,
        })),
        // `HasFlag(flag)`: (this & flag) == flag. Enum values model as integers.
        W::Enum(EnumMethod::HasFlag) => {
            let flag = emu.pop().as_i64()?;
            let this = emu.pop().as_i64()?;
            Some(Intrinsic::Value(Value::I32(((this & flag) == flag) as i32)))
        }
        _ => Some(Intrinsic::Unhandled),
    }
}
