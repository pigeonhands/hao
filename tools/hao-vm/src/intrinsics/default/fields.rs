//! Well-known BCL static fields (`String.Empty`, `IntPtr.Zero`, …): the value
//! an `ldsfld` of one reads.

use hao::dotnet::entries::well_known::{
    BitConverterField, BooleanField, DateTimeField, DecimalField, IntPtrField, StringField,
    TimeSpanField, TypeField, UIntPtrField, WellKnownField,
};

use crate::intrinsics::Intrinsic;
use crate::value::Value;
use crate::BclValue;
use rust_decimal::Decimal;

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
        WellKnownField::DateTime(DateTimeField::MinValue) => Value::Bcl(BclValue::DateTime(0)),
        WellKnownField::DateTime(DateTimeField::MaxValue) => {
            Value::Bcl(BclValue::DateTime(3_155_378_975_999_999_999))
        }
        // 1970-01-01, a UTC time.
        WellKnownField::DateTime(DateTimeField::UnixEpoch) => {
            Value::Bcl(BclValue::DateTime(621_355_968_000_000_000 | 1 << 62))
        }
        WellKnownField::TimeSpan(TimeSpanField::Zero) => Value::Bcl(BclValue::TimeSpan(0)),
        WellKnownField::TimeSpan(TimeSpanField::MaxValue) => {
            Value::Bcl(BclValue::TimeSpan(i64::MAX))
        }
        WellKnownField::TimeSpan(TimeSpanField::MinValue) => {
            Value::Bcl(BclValue::TimeSpan(i64::MIN))
        }
        // C# reads `0m`, `1m` and `-1m` from these.
        WellKnownField::Decimal(field) => Value::Bcl(BclValue::Decimal(match field {
            DecimalField::Zero => Decimal::ZERO,
            DecimalField::One => Decimal::ONE,
            DecimalField::MinusOne => Decimal::NEGATIVE_ONE,
            DecimalField::MaxValue => Decimal::MAX,
            DecimalField::MinValue => Decimal::MIN,
        })),
        // A value of a BCL struct the VM doesn't hold yet: read like an
        // unmodeled field.
        WellKnownField::Guid(_) => return Intrinsic::Unhandled,
    })
}
