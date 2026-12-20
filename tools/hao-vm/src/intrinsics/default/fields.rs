//! Well-known BCL static fields (`String.Empty`, `IntPtr.Zero`, …): the value
//! an `ldsfld` of one reads.

use hao::dotnet::entries::well_known::{
    BitConverterField, BooleanField, IntPtrField, StringField, TypeField, UIntPtrField,
    WellKnownField,
};

use crate::intrinsics::Intrinsic;
use crate::value::Value;

/// The value of a catalog static field.
pub(super) fn static_field(field: WellKnownField) -> Intrinsic {
    Intrinsic::Value(match field {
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
        // Values of BCL structs the VM doesn't hold yet: read like an
        // unmodeled field.
        WellKnownField::Decimal(_)
        | WellKnownField::DateTime(_)
        | WellKnownField::TimeSpan(_)
        | WellKnownField::Guid(_) => return Intrinsic::Unhandled,
    })
}
