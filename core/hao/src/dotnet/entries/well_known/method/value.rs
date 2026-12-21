//! The BCL structs that hold a value: `Decimal`, `DateTime`, `TimeSpan` and
//! `Guid`. Their operators, constructors, accessors and formatting, one group
//! per type, folded into [`WellKnownMethod`] like the other groups.
//!
//! Conversions out of `decimal` share a name and a parameter and differ only
//! in what they return (`op_Explicit(decimal) → int`, `→ long`, …): a token
//! is recognized by its return type too.

use super::super::SystemType;
use super::WellKnownMethod;
use crate::MethodRegistry;

/// `System.Decimal`: constructors, operators, the static arithmetic and
/// rounding helpers, parsing and formatting.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Decimal, member_of = WellKnownMethod::Decimal)]
pub enum DecimalMethod {
    #[sig(ctor ".ctor" (i32) -> void)]
    CtorI32,
    #[sig(ctor ".ctor" (u32) -> void)]
    CtorU32,
    #[sig(ctor ".ctor" (i64) -> void)]
    CtorI64,
    #[sig(ctor ".ctor" (u64) -> void)]
    CtorU64,
    #[sig(ctor ".ctor" (f32) -> void)]
    CtorF32,
    #[sig(ctor ".ctor" (f64) -> void)]
    CtorF64,
    /// `new decimal(int[] bits)`, the layout `GetBits` returns.
    #[sig(ctor ".ctor" ([i32]) -> void)]
    CtorBits,
    /// `new decimal(lo, mid, hi, isNegative, scale)`: how C# emits a literal.
    #[sig(ctor ".ctor" (i32, i32, i32, bool, u8) -> void)]
    CtorParts,

    #[sig(static "op_Addition" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Addition,
    #[sig(static "op_Subtraction" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Subtraction,
    #[sig(static "op_Multiply" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Multiply,
    #[sig(static "op_Division" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Division,
    #[sig(static "op_Modulus" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Modulus,
    #[sig(static "op_UnaryNegation" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    op_UnaryNegation,
    #[sig(static "op_UnaryPlus" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    op_UnaryPlus,
    #[sig(static "op_Increment" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Increment,
    #[sig(static "op_Decrement" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    op_Decrement,
    #[sig(static "op_Equality" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_Inequality,
    #[sig(static "op_LessThan" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_LessThan,
    #[sig(static "op_LessThanOrEqual" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_LessThanOrEqual,
    #[sig(static "op_GreaterThan" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_GreaterThan,
    #[sig(static "op_GreaterThanOrEqual" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    op_GreaterThanOrEqual,

    #[sig(static "op_Implicit" (u8) -> { SystemType::Decimal })]
    FromU8,
    #[sig(static "op_Implicit" (i8) -> { SystemType::Decimal })]
    FromI8,
    #[sig(static "op_Implicit" (i16) -> { SystemType::Decimal })]
    FromI16,
    #[sig(static "op_Implicit" (u16) -> { SystemType::Decimal })]
    FromU16,
    #[sig(static "op_Implicit" (char) -> { SystemType::Decimal })]
    FromChar,
    #[sig(static "op_Implicit" (i32) -> { SystemType::Decimal })]
    FromI32,
    #[sig(static "op_Implicit" (u32) -> { SystemType::Decimal })]
    FromU32,
    #[sig(static "op_Implicit" (i64) -> { SystemType::Decimal })]
    FromI64,
    #[sig(static "op_Implicit" (u64) -> { SystemType::Decimal })]
    FromU64,
    #[sig(static "op_Explicit" (f32) -> { SystemType::Decimal })]
    FromF32,
    #[sig(static "op_Explicit" (f64) -> { SystemType::Decimal })]
    FromF64,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> u8)]
    ToU8,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> i8)]
    ToI8,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> i16)]
    ToI16,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> u16)]
    ToU16,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> char)]
    ToChar,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> i32)]
    ToI32,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> u32)]
    ToU32,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> i64)]
    ToI64,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> u64)]
    ToU64,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> f32)]
    ToF32,
    #[sig(static "op_Explicit" ({ SystemType::Decimal }) -> f64)]
    ToF64,

    #[sig(static "Add" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Add,
    #[sig(static "Subtract" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Subtract,
    #[sig(static "Multiply" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Multiply,
    #[sig(static "Divide" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Divide,
    #[sig(static "Remainder" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Remainder,
    #[sig(static "Negate" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Negate,
    #[sig(static "Abs" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Abs,
    #[sig(static "Max" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Max,
    #[sig(static "Min" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    Min,
    #[sig(static "Round" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Round,
    #[sig(static "Round" ({ SystemType::Decimal }, i32) -> { SystemType::Decimal })]
    RoundDigits,
    #[sig(static "Round" ({ SystemType::Decimal }, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundMode,
    #[sig(static "Round" ({ SystemType::Decimal }, i32, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundDigitsMode,
    #[sig(static "Truncate" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Truncate,
    #[sig(static "Floor" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Floor,
    #[sig(static "Ceiling" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    Ceiling,
    #[sig(static "Compare" ({ SystemType::Decimal }, { SystemType::Decimal }) -> i32)]
    Compare,
    #[sig(static "Equals" ({ SystemType::Decimal }, { SystemType::Decimal }) -> bool)]
    EqualsStatic,
    #[sig(instance "Equals" ({ SystemType::Decimal }) -> bool)]
    Equals,
    #[sig(instance "Equals" (object) -> bool)]
    EqualsObject,
    #[sig(instance "CompareTo" ({ SystemType::Decimal }) -> i32)]
    CompareTo,
    #[sig(instance "CompareTo" (object) -> i32)]
    CompareToObject,
    #[sig(instance "GetHashCode" () -> i32)]
    GetHashCode,
    #[sig(static "GetBits" ({ SystemType::Decimal }) -> [i32])]
    GetBits,
    #[sig(static "ToInt32" ({ SystemType::Decimal }) -> i32)]
    ToInt32,
    #[sig(static "ToInt64" ({ SystemType::Decimal }) -> i64)]
    ToInt64,
    #[sig(static "ToDouble" ({ SystemType::Decimal }) -> f64)]
    ToDouble,
    #[sig(static "ToSingle" ({ SystemType::Decimal }) -> f32)]
    ToSingle,

    #[sig(static "Parse" (string) -> { SystemType::Decimal })]
    Parse,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> { SystemType::Decimal })]
    ParseProvider,
    #[sig(static "TryParse" (string, (byref { SystemType::Decimal })) -> bool)]
    TryParse,
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
}

/// `System.DateTime`: constructors, the clock, components, arithmetic with
/// `TimeSpan`, comparison and formatting.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::DateTime, member_of = WellKnownMethod::DateTime)]
pub enum DateTimeMethod {
    #[sig(ctor ".ctor" (i64) -> void)]
    CtorTicks,
    #[sig(ctor ".ctor" (i64, { SystemType::DateTimeKind }) -> void)]
    CtorTicksKind,
    #[sig(ctor ".ctor" (i32, i32, i32) -> void)]
    CtorDate,
    #[sig(ctor ".ctor" (i32, i32, i32, i32, i32, i32) -> void)]
    CtorDateTime,
    #[sig(ctor ".ctor" (i32, i32, i32, i32, i32, i32, { SystemType::DateTimeKind }) -> void)]
    CtorDateTimeKind,
    #[sig(ctor ".ctor" (i32, i32, i32, i32, i32, i32, i32) -> void)]
    CtorDateTimeMilliseconds,

    #[sig(static "get_Now" () -> { SystemType::DateTime })]
    get_Now,
    #[sig(static "get_UtcNow" () -> { SystemType::DateTime })]
    get_UtcNow,
    #[sig(static "get_Today" () -> { SystemType::DateTime })]
    get_Today,

    #[sig(instance "get_Year" () -> i32)]
    get_Year,
    #[sig(instance "get_Month" () -> i32)]
    get_Month,
    #[sig(instance "get_Day" () -> i32)]
    get_Day,
    #[sig(instance "get_Hour" () -> i32)]
    get_Hour,
    #[sig(instance "get_Minute" () -> i32)]
    get_Minute,
    #[sig(instance "get_Second" () -> i32)]
    get_Second,
    #[sig(instance "get_Millisecond" () -> i32)]
    get_Millisecond,
    #[sig(instance "get_Ticks" () -> i64)]
    get_Ticks,
    #[sig(instance "get_Date" () -> { SystemType::DateTime })]
    get_Date,
    #[sig(instance "get_Kind" () -> { SystemType::DateTimeKind })]
    get_Kind,
    #[sig(instance "get_DayOfWeek" () -> { SystemType::DayOfWeek })]
    get_DayOfWeek,
    #[sig(instance "get_DayOfYear" () -> i32)]
    get_DayOfYear,
    #[sig(instance "get_TimeOfDay" () -> { SystemType::TimeSpan })]
    get_TimeOfDay,

    #[sig(instance "Add" ({ SystemType::TimeSpan }) -> { SystemType::DateTime })]
    Add,
    #[sig(instance "AddTicks" (i64) -> { SystemType::DateTime })]
    AddTicks,
    #[sig(instance "AddMilliseconds" (f64) -> { SystemType::DateTime })]
    AddMilliseconds,
    #[sig(instance "AddSeconds" (f64) -> { SystemType::DateTime })]
    AddSeconds,
    #[sig(instance "AddMinutes" (f64) -> { SystemType::DateTime })]
    AddMinutes,
    #[sig(instance "AddHours" (f64) -> { SystemType::DateTime })]
    AddHours,
    #[sig(instance "AddDays" (f64) -> { SystemType::DateTime })]
    AddDays,
    #[sig(instance "AddMonths" (i32) -> { SystemType::DateTime })]
    AddMonths,
    #[sig(instance "AddYears" (i32) -> { SystemType::DateTime })]
    AddYears,
    #[sig(instance "Subtract" ({ SystemType::DateTime }) -> { SystemType::TimeSpan })]
    Subtract,
    #[sig(instance "Subtract" ({ SystemType::TimeSpan }) -> { SystemType::DateTime })]
    SubtractSpan,

    #[sig(static "op_Addition" ({ SystemType::DateTime }, { SystemType::TimeSpan }) -> { SystemType::DateTime })]
    op_Addition,
    #[sig(static "op_Subtraction" ({ SystemType::DateTime }, { SystemType::DateTime }) -> { SystemType::TimeSpan })]
    op_Subtraction,
    #[sig(static "op_Subtraction" ({ SystemType::DateTime }, { SystemType::TimeSpan }) -> { SystemType::DateTime })]
    op_SubtractionSpan,
    #[sig(static "op_Equality" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_Inequality,
    #[sig(static "op_LessThan" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_LessThan,
    #[sig(static "op_LessThanOrEqual" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_LessThanOrEqual,
    #[sig(static "op_GreaterThan" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_GreaterThan,
    #[sig(static "op_GreaterThanOrEqual" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    op_GreaterThanOrEqual,

    #[sig(static "Compare" ({ SystemType::DateTime }, { SystemType::DateTime }) -> i32)]
    Compare,
    #[sig(static "Equals" ({ SystemType::DateTime }, { SystemType::DateTime }) -> bool)]
    EqualsStatic,
    #[sig(instance "Equals" ({ SystemType::DateTime }) -> bool)]
    Equals,
    #[sig(instance "Equals" (object) -> bool)]
    EqualsObject,
    #[sig(instance "CompareTo" ({ SystemType::DateTime }) -> i32)]
    CompareTo,
    #[sig(instance "CompareTo" (object) -> i32)]
    CompareToObject,
    #[sig(instance "GetHashCode" () -> i32)]
    GetHashCode,
    #[sig(static "DaysInMonth" (i32, i32) -> i32)]
    DaysInMonth,
    #[sig(static "IsLeapYear" (i32) -> bool)]
    IsLeapYear,
    #[sig(instance "ToBinary" () -> i64)]
    ToBinary,
    #[sig(static "FromBinary" (i64) -> { SystemType::DateTime })]
    FromBinary,
    #[sig(static "SpecifyKind" ({ SystemType::DateTime }, { SystemType::DateTimeKind }) -> { SystemType::DateTime })]
    SpecifyKind,
    #[sig(instance "ToUniversalTime" () -> { SystemType::DateTime })]
    ToUniversalTime,
    #[sig(instance "ToLocalTime" () -> { SystemType::DateTime })]
    ToLocalTime,

    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
}

/// `System.TimeSpan`: constructors, the `From*` factories, components and
/// totals, arithmetic, comparison and formatting.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::TimeSpan, member_of = WellKnownMethod::TimeSpan)]
pub enum TimeSpanMethod {
    #[sig(ctor ".ctor" (i64) -> void)]
    CtorTicks,
    #[sig(ctor ".ctor" (i32, i32, i32) -> void)]
    CtorHms,
    #[sig(ctor ".ctor" (i32, i32, i32, i32) -> void)]
    CtorDhms,
    #[sig(ctor ".ctor" (i32, i32, i32, i32, i32) -> void)]
    CtorDhmsMilliseconds,

    #[sig(static "FromTicks" (i64) -> { SystemType::TimeSpan })]
    FromTicks,
    #[sig(static "FromDays" (f64) -> { SystemType::TimeSpan })]
    FromDays,
    #[sig(static "FromHours" (f64) -> { SystemType::TimeSpan })]
    FromHours,
    #[sig(static "FromMinutes" (f64) -> { SystemType::TimeSpan })]
    FromMinutes,
    #[sig(static "FromSeconds" (f64) -> { SystemType::TimeSpan })]
    FromSeconds,
    #[sig(static "FromMilliseconds" (f64) -> { SystemType::TimeSpan })]
    FromMilliseconds,
    #[sig(static "FromDays" (i32) -> { SystemType::TimeSpan })]
    FromDaysInt,
    #[sig(static "FromHours" (i32) -> { SystemType::TimeSpan })]
    FromHoursInt,
    #[sig(static "FromMinutes" (i64) -> { SystemType::TimeSpan })]
    FromMinutesInt,
    #[sig(static "FromSeconds" (i64) -> { SystemType::TimeSpan })]
    FromSecondsInt,
    /// `FromMilliseconds(long milliseconds, long microseconds = 0)`.
    #[sig(static "FromMilliseconds" (i64, i64) -> { SystemType::TimeSpan })]
    FromMillisecondsInt,

    #[sig(instance "get_Days" () -> i32)]
    get_Days,
    #[sig(instance "get_Hours" () -> i32)]
    get_Hours,
    #[sig(instance "get_Minutes" () -> i32)]
    get_Minutes,
    #[sig(instance "get_Seconds" () -> i32)]
    get_Seconds,
    #[sig(instance "get_Milliseconds" () -> i32)]
    get_Milliseconds,
    #[sig(instance "get_Ticks" () -> i64)]
    get_Ticks,
    #[sig(instance "get_TotalDays" () -> f64)]
    get_TotalDays,
    #[sig(instance "get_TotalHours" () -> f64)]
    get_TotalHours,
    #[sig(instance "get_TotalMinutes" () -> f64)]
    get_TotalMinutes,
    #[sig(instance "get_TotalSeconds" () -> f64)]
    get_TotalSeconds,
    #[sig(instance "get_TotalMilliseconds" () -> f64)]
    get_TotalMilliseconds,

    #[sig(instance "Add" ({ SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    Add,
    #[sig(instance "Subtract" ({ SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    Subtract,
    #[sig(instance "Negate" () -> { SystemType::TimeSpan })]
    Negate,
    #[sig(instance "Duration" () -> { SystemType::TimeSpan })]
    Duration,
    #[sig(instance "Multiply" (f64) -> { SystemType::TimeSpan })]
    Multiply,
    #[sig(instance "Divide" (f64) -> { SystemType::TimeSpan })]
    Divide,
    #[sig(instance "Divide" ({ SystemType::TimeSpan }) -> f64)]
    DivideSpan,

    #[sig(static "op_Addition" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    op_Addition,
    #[sig(static "op_Subtraction" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    op_Subtraction,
    #[sig(static "op_UnaryNegation" ({ SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    op_UnaryNegation,
    #[sig(static "op_UnaryPlus" ({ SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    op_UnaryPlus,
    #[sig(static "op_Multiply" ({ SystemType::TimeSpan }, f64) -> { SystemType::TimeSpan })]
    op_Multiply,
    #[sig(static "op_Multiply" (f64, { SystemType::TimeSpan }) -> { SystemType::TimeSpan })]
    op_MultiplyScalarFirst,
    #[sig(static "op_Division" ({ SystemType::TimeSpan }, f64) -> { SystemType::TimeSpan })]
    op_Division,
    #[sig(static "op_Division" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> f64)]
    op_DivisionSpan,
    #[sig(static "op_Equality" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_Inequality,
    #[sig(static "op_LessThan" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_LessThan,
    #[sig(static "op_LessThanOrEqual" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_LessThanOrEqual,
    #[sig(static "op_GreaterThan" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_GreaterThan,
    #[sig(static "op_GreaterThanOrEqual" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    op_GreaterThanOrEqual,

    #[sig(static "Compare" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> i32)]
    Compare,
    #[sig(static "Equals" ({ SystemType::TimeSpan }, { SystemType::TimeSpan }) -> bool)]
    EqualsStatic,
    #[sig(instance "Equals" ({ SystemType::TimeSpan }) -> bool)]
    Equals,
    #[sig(instance "Equals" (object) -> bool)]
    EqualsObject,
    #[sig(instance "CompareTo" ({ SystemType::TimeSpan }) -> i32)]
    CompareTo,
    #[sig(instance "CompareTo" (object) -> i32)]
    CompareToObject,
    #[sig(instance "GetHashCode" () -> i32)]
    GetHashCode,

    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
}

/// `System.Guid`: constructors, `NewGuid`, parsing, bytes, comparison and
/// formatting.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Guid, member_of = WellKnownMethod::Guid)]
pub enum GuidMethod {
    #[sig(ctor ".ctor" (string) -> void)]
    CtorString,
    #[sig(ctor ".ctor" ([u8]) -> void)]
    CtorBytes,
    /// `new Guid(int a, short b, short c, byte[] d)`.
    #[sig(ctor ".ctor" (i32, i16, i16, [u8]) -> void)]
    CtorParts,
    /// `new Guid(int a, short b, short c, byte d, …, byte k)`.
    #[sig(ctor ".ctor" (i32, i16, i16, u8, u8, u8, u8, u8, u8, u8, u8) -> void)]
    CtorPartsBytes,

    #[sig(static "NewGuid" () -> { SystemType::Guid })]
    NewGuid,
    #[sig(static "Parse" (string) -> { SystemType::Guid })]
    Parse,
    #[sig(static "TryParse" (string, (byref { SystemType::Guid })) -> bool)]
    TryParse,
    #[sig(instance "ToByteArray" () -> [u8])]
    ToByteArray,

    #[sig(static "op_Equality" ({ SystemType::Guid }, { SystemType::Guid }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::Guid }, { SystemType::Guid }) -> bool)]
    op_Inequality,
    #[sig(instance "Equals" ({ SystemType::Guid }) -> bool)]
    Equals,
    #[sig(instance "Equals" (object) -> bool)]
    EqualsObject,
    #[sig(instance "CompareTo" ({ SystemType::Guid }) -> i32)]
    CompareTo,
    #[sig(instance "CompareTo" (object) -> i32)]
    CompareToObject,
    #[sig(instance "GetHashCode" () -> i32)]
    GetHashCode,

    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::{MathMethod, WellKnownField};
    use crate::dotnet::signature::TypeSig;
    use crate::prelude::*;

    fn round_trip(methods: impl IntoIterator<Item = WellKnownMethod>) {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for method in methods {
            let token = module.import_well_known_method(method).unwrap();
            assert_eq!(token.well_known_method(), Some(method), "{method:?}");
        }
    }

    #[test]
    fn overloads_differing_only_in_return_type_recognize() {
        use DecimalMethod::*;
        round_trip(
            [
                ToU8, ToI8, ToI16, ToU16, ToChar, ToI32, ToU32, ToI64, ToU64, ToF32, ToF64,
            ]
            .map(WellKnownMethod::from),
        );
    }

    #[test]
    fn value_struct_overloads_recognize() {
        round_trip(
            [
                DecimalMethod::CtorI32,
                DecimalMethod::CtorF64,
                DecimalMethod::CtorBits,
                DecimalMethod::CtorParts,
                DecimalMethod::FromI32,
                DecimalMethod::FromU64,
                DecimalMethod::FromF64,
                DecimalMethod::RoundDigitsMode,
                DecimalMethod::Equals,
                DecimalMethod::EqualsObject,
                DecimalMethod::TryParse,
                DecimalMethod::ToStringFormatProvider,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                DateTimeMethod::CtorDateTime,
                DateTimeMethod::CtorDateTimeKind,
                DateTimeMethod::CtorDateTimeMilliseconds,
                DateTimeMethod::Subtract,
                DateTimeMethod::SubtractSpan,
                DateTimeMethod::op_Subtraction,
                DateTimeMethod::op_SubtractionSpan,
                DateTimeMethod::get_DayOfWeek,
                DateTimeMethod::get_UtcNow,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                TimeSpanMethod::FromDays,
                TimeSpanMethod::FromDaysInt,
                TimeSpanMethod::FromMillisecondsInt,
                TimeSpanMethod::Divide,
                TimeSpanMethod::DivideSpan,
                TimeSpanMethod::op_Division,
                TimeSpanMethod::op_DivisionSpan,
                TimeSpanMethod::op_MultiplyScalarFirst,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                GuidMethod::CtorString,
                GuidMethod::CtorBytes,
                GuidMethod::CtorParts,
                GuidMethod::CtorPartsBytes,
                GuidMethod::TryParse,
                GuidMethod::ToStringFormat,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                MathMethod::MinI32,
                MathMethod::MinDecimal,
                MathMethod::RoundDecimalDigits,
                MathMethod::Round,
                MathMethod::ClampDecimal,
            ]
            .map(WellKnownMethod::from),
        );
    }

    #[test]
    fn a_value_struct_is_a_value_type_in_signatures() {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let sig = DecimalMethod::op_Addition.method_sig(&mut module).unwrap();
        assert!(matches!(sig.ret, TypeSig::ValueType(_)), "{:?}", sig.ret);
        let field = module
            .import_well_known_field(WellKnownField::Guid(super::super::super::GuidField::Empty))
            .unwrap();
        assert_eq!(
            field.well_known_field(),
            Some(WellKnownField::Guid(super::super::super::GuidField::Empty))
        );
    }
}
