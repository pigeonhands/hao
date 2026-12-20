//! Values of the BCL structs the VM holds by value: `Decimal`, `DateTime`,
//! `TimeSpan` and `Guid`. They are immutable, so a plain copy has the struct's semantics.

use hao::dotnet::entries::TypeDefOrRef;
use hao::prelude::well_known::{SystemType, TypeRegistry};

/// The ticks of a `DateTime`'s `_dateData`; its top two bits are the kind.
pub(crate) const DATE_TICKS_MASK: u64 = 0x3FFF_FFFF_FFFF_FFFF;
/// Where the `DateTimeKind` sits in `_dateData`.
pub(crate) const DATE_KIND_SHIFT: u32 = 62;

/// The ticks of a `DateTime` stored as `data`.
pub(crate) fn date_ticks(data: u64) -> i64 {
    (data & DATE_TICKS_MASK) as i64
}

/// A value of a BCL struct, as [`Value::Bcl`](crate::Value::Bcl). Equal as
/// .NET's `Equals` says: a `decimal` by its number, whatever its scale
/// (`1.0m == 1.00m`), a `DateTime` by its ticks, whatever its kind.
#[derive(Debug, Clone, Copy)]
pub enum BclValue {
    /// A `System.Decimal`: a 96-bit integer, a sign and a scale of 0 to 28,
    /// the same layout as .NET's.
    Decimal(rust_decimal::Decimal),
    /// A `System.DateTime`, as .NET stores it: the ticks since 0001-01-01 in
    /// the low 62 bits, the `DateTimeKind` in the top two.
    DateTime(u64),
    /// A `System.TimeSpan`: its ticks (100 ns each).
    TimeSpan(i64),
    /// A `System.Guid`: its 16 bytes in `ToByteArray`'s order.
    Guid([u8; 16]),
}

impl BclValue {
    /// `default(T)` for the BCL struct `ty`, if it is one held by value.
    pub fn zero_of(ty: &TypeDefOrRef) -> Option<BclValue> {
        match SystemType::from_type(ty)? {
            SystemType::Decimal => Some(BclValue::Decimal(rust_decimal::Decimal::ZERO)),
            SystemType::DateTime => Some(BclValue::DateTime(0)),
            SystemType::TimeSpan => Some(BclValue::TimeSpan(0)),
            SystemType::Guid => Some(BclValue::Guid([0; 16])),
            _ => None,
        }
    }

    /// The struct this is a value of.
    pub fn system_type(&self) -> SystemType {
        match self {
            BclValue::Decimal(_) => SystemType::Decimal,
            BclValue::DateTime(_) => SystemType::DateTime,
            BclValue::TimeSpan(_) => SystemType::TimeSpan,
            BclValue::Guid(_) => SystemType::Guid,
        }
    }
}

impl PartialEq for BclValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (BclValue::Decimal(a), BclValue::Decimal(b)) => a == b,
            (BclValue::DateTime(a), BclValue::DateTime(b)) => date_ticks(*a) == date_ticks(*b),
            (BclValue::TimeSpan(a), BclValue::TimeSpan(b)) => a == b,
            (BclValue::Guid(a), BclValue::Guid(b)) => a == b,
            // Different structs are never equal.
            (
                BclValue::Decimal(_)
                | BclValue::DateTime(_)
                | BclValue::TimeSpan(_)
                | BclValue::Guid(_),
                _,
            ) => false,
        }
    }
}
