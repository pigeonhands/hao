//! The primitive numeric types beside `Int32`, `Int64`, `UInt32` and `Byte`
//! (which are in `primitive.rs`): `SByte`, `Int16`, `UInt16`, `UInt64`, `Double`
//! and `Single` formatting and parsing, the floating-point classification
//! predicates, and `Boolean`'s. Overloads share a name, so a caller reading a
//! call back tells them apart by its parameter types.

use super::super::{SystemGlobalizationType, SystemType};
use super::WellKnownMethod;
use crate::MethodRegistry;

/// `SByte` formatting and parsing.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::SByte, member_of = WellKnownMethod::SByte)]
pub enum SByteMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> i8)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> i8)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> i8)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> i8)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref i8)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref i8)) -> bool)]
    TryParseStyles,
}

/// `Int16` formatting and parsing.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Int16, member_of = WellKnownMethod::Int16)]
pub enum Int16Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> i16)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> i16)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> i16)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> i16)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref i16)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref i16)) -> bool)]
    TryParseStyles,
}

/// `UInt16` formatting and parsing.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::UInt16, member_of = WellKnownMethod::UInt16)]
pub enum UInt16Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> u16)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> u16)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> u16)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> u16)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref u16)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref u16)) -> bool)]
    TryParseStyles,
}

/// `UInt64` formatting and parsing.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::UInt64, member_of = WellKnownMethod::UInt64)]
pub enum UInt64Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> u64)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> u64)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> u64)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> u64)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref u64)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref u64)) -> bool)]
    TryParseStyles,
}

/// `Double` formatting, parsing and classification.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Double, member_of = WellKnownMethod::Double)]
pub enum DoubleMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> f64)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> f64)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> f64)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> f64)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref f64)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref f64)) -> bool)]
    TryParseStyles,
    #[sig(static "IsNaN" (f64) -> bool)]
    IsNaN,
    #[sig(static "IsInfinity" (f64) -> bool)]
    IsInfinity,
    #[sig(static "IsPositiveInfinity" (f64) -> bool)]
    IsPositiveInfinity,
    #[sig(static "IsNegativeInfinity" (f64) -> bool)]
    IsNegativeInfinity,
    #[sig(static "IsFinite" (f64) -> bool)]
    IsFinite,
    #[sig(static "IsNegative" (f64) -> bool)]
    IsNegative,
}

/// `Single` formatting, parsing and classification.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Single, member_of = WellKnownMethod::Single)]
pub enum SingleMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> f32)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> f32)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> f32)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> f32)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref f32)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref f32)) -> bool)]
    TryParseStyles,
    #[sig(static "IsNaN" (f32) -> bool)]
    IsNaN,
    #[sig(static "IsInfinity" (f32) -> bool)]
    IsInfinity,
    #[sig(static "IsPositiveInfinity" (f32) -> bool)]
    IsPositiveInfinity,
    #[sig(static "IsNegativeInfinity" (f32) -> bool)]
    IsNegativeInfinity,
    #[sig(static "IsFinite" (f32) -> bool)]
    IsFinite,
    #[sig(static "IsNegative" (f32) -> bool)]
    IsNegative,
}

/// `Boolean` formatting and parsing.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Boolean, member_of = WellKnownMethod::Boolean)]
pub enum BooleanMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(static "Parse" (string) -> bool)]
    Parse,
    #[sig(static "TryParse" (string, (byref bool)) -> bool)]
    TryParse,
}
