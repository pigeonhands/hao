//! Formatting, parsing and classification on `Int32`, `Int64`, `UInt32`, `Byte`
//! and `Char`.

use super::super::{SystemGlobalizationType, SystemType};
use super::WellKnownMethod;
use crate::MethodRegistry;

/// `Int32` formatting and parsing. Overloads share a name, so a caller reading a
/// call back tells them apart by its parameter types.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Int32, member_of = WellKnownMethod::Int32)]
pub enum Int32Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> i32)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> i32)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> i32)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> i32)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref i32)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref i32)) -> bool)]
    TryParseStyles,
}

/// `Int64` formatting and parsing. Overloads share a name, so a caller reading a
/// call back tells them apart by its parameter types.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Int64, member_of = WellKnownMethod::Int64)]
pub enum Int64Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> i64)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> i64)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> i64)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> i64)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref i64)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref i64)) -> bool)]
    TryParseStyles,
}

/// `UInt32` formatting and parsing. Overloads share a name, so a caller reading a
/// call back tells them apart by its parameter types.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::UInt32, member_of = WellKnownMethod::UInt32)]
pub enum UInt32Method {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> u32)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> u32)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> u32)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> u32)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref u32)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref u32)) -> bool)]
    TryParseStyles,
}

/// `Byte` formatting and parsing. Overloads share a name, so a caller reading a
/// call back tells them apart by its parameter types.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Byte, member_of = WellKnownMethod::Byte)]
pub enum ByteMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "ToString" (string) -> string)]
    ToStringFormat,
    #[sig(instance "ToString" ({ SystemType::IFormatProvider }) -> string)]
    ToStringProvider,
    #[sig(instance "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringFormatProvider,
    #[sig(static "Parse" (string) -> u8)]
    Parse,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }) -> u8)]
    ParseStyles,
    #[sig(static "Parse" (string, { SystemType::IFormatProvider }) -> u8)]
    ParseProvider,
    #[sig(static "Parse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }) -> u8)]
    ParseStylesProvider,
    #[sig(static "TryParse" (string, (byref u8)) -> bool)]
    TryParse,
    #[sig(static "TryParse" (string, { SystemGlobalizationType::NumberStyles }, { SystemType::IFormatProvider }, (byref u8)) -> bool)]
    TryParseStyles,
}

/// `System.Char` classification and case mapping. The `(string, int)` overloads
/// test the char at an index of the string.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Char, member_of = WellKnownMethod::Char)]
pub enum CharMethod {
    #[sig(static "IsDigit" (char) -> bool)]
    IsDigit,
    #[sig(static "IsDigit" (string, i32) -> bool)]
    IsDigitAt,
    #[sig(static "IsLetter" (char) -> bool)]
    IsLetter,
    #[sig(static "IsLetter" (string, i32) -> bool)]
    IsLetterAt,
    #[sig(static "IsLetterOrDigit" (char) -> bool)]
    IsLetterOrDigit,
    #[sig(static "IsLetterOrDigit" (string, i32) -> bool)]
    IsLetterOrDigitAt,
    #[sig(static "IsWhiteSpace" (char) -> bool)]
    IsWhiteSpace,
    #[sig(static "IsWhiteSpace" (string, i32) -> bool)]
    IsWhiteSpaceAt,
    #[sig(static "IsUpper" (char) -> bool)]
    IsUpper,
    #[sig(static "IsUpper" (string, i32) -> bool)]
    IsUpperAt,
    #[sig(static "IsLower" (char) -> bool)]
    IsLower,
    #[sig(static "IsLower" (string, i32) -> bool)]
    IsLowerAt,
    #[sig(static "ToUpper" (char) -> char)]
    ToUpper,
    #[sig(static "ToLower" (char) -> char)]
    ToLower,
    #[sig(static "ToUpperInvariant" (char) -> char)]
    ToUpperInvariant,
    #[sig(static "ToLowerInvariant" (char) -> char)]
    ToLowerInvariant,
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(static "ToString" (char) -> string)]
    ToStringStatic,
    #[sig(static "IsControl" (char) -> bool)]
    IsControl,
    #[sig(static "IsControl" (string, i32) -> bool)]
    IsControlAt,
    #[sig(static "IsNumber" (char) -> bool)]
    IsNumber,
    #[sig(static "IsNumber" (string, i32) -> bool)]
    IsNumberAt,
    #[sig(static "IsPunctuation" (char) -> bool)]
    IsPunctuation,
    #[sig(static "IsPunctuation" (string, i32) -> bool)]
    IsPunctuationAt,
    #[sig(static "IsSymbol" (char) -> bool)]
    IsSymbol,
    #[sig(static "IsSymbol" (string, i32) -> bool)]
    IsSymbolAt,
    #[sig(static "IsSeparator" (char) -> bool)]
    IsSeparator,
    #[sig(static "IsSeparator" (string, i32) -> bool)]
    IsSeparatorAt,
    #[sig(static "IsHighSurrogate" (char) -> bool)]
    IsHighSurrogate,
    #[sig(static "IsLowSurrogate" (char) -> bool)]
    IsLowSurrogate,
    #[sig(static "GetNumericValue" (char) -> f64)]
    GetNumericValue,
    #[sig(static "ConvertToUtf32" (char, char) -> i32)]
    ConvertToUtf32,
    #[sig(static "ConvertFromUtf32" (i32) -> string)]
    ConvertFromUtf32,
}
