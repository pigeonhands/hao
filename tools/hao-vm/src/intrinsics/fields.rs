//! Static fields of other assemblies: the value an `ldsfld` of one reads.
//!
//! A well-known BCL field (`String.Empty`, `IntPtr.Zero`, …) has its value; any
//! other field of a type outside the module reads as unknown, as an unmodeled
//! call's result does.

use hao::dotnet::entries::well_known::{
    BitConverterField, BooleanField, IntPtrField, StringField, TypeField, UIntPtrField,
    WellKnownField,
};
use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::MemberRefSig;

use crate::value::Value;

/// The value of the external static field `insn` (an `ldsfld`) loads; `None`
/// if its operand isn't a field reference.
pub(crate) fn external_static(insn: &Instruction) -> Option<Value> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    if let Some(field) = token.well_known_field() {
        return Some(value_of(field));
    }
    match token {
        MemberToken::MemberRef(r) if matches!(r.get().signature, MemberRefSig::Field(_)) => {
            Some(Value::Unknown)
        }
        _ => None,
    }
}

fn value_of(field: WellKnownField) -> Value {
    match field {
        WellKnownField::String(StringField::Empty) => Value::Str(String::new()),
        WellKnownField::Boolean(BooleanField::TrueString) => Value::Str("True".into()),
        WellKnownField::Boolean(BooleanField::FalseString) => Value::Str("False".into()),
        // Every platform .NET runs on is little-endian.
        WellKnownField::BitConverter(BitConverterField::IsLittleEndian) => Value::I32(1),
        // Native integers are modeled at 32 bits.
        WellKnownField::IntPtr(IntPtrField::Zero) | WellKnownField::UIntPtr(UIntPtrField::Zero) => {
            Value::I32(0)
        }
        WellKnownField::Type(TypeField::EmptyTypes) => Value::array(None, Vec::new()),
    }
}
