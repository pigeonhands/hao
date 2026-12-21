//! Building and encoding text: `StringBuilder`, the interpolated-string
//! handlers and `Encoding`.

use super::super::{
    StringBuilderNestedType, SystemRuntimeCompilerServicesType, SystemTextType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemTextType::StringBuilder, member_of = WellKnownMethod::StringBuilder)]
pub enum StringBuilderMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (string) -> void)]
    NewStr,
    #[sig(instance "Append" (string) -> { SystemTextType::StringBuilder })]
    AppendStr,
    #[sig(instance "Append" (char) -> { SystemTextType::StringBuilder })]
    AppendChar,
    #[sig(instance "Append" (i32) -> { SystemTextType::StringBuilder })]
    AppendI32,
    #[sig(instance "Append" (object) -> { SystemTextType::StringBuilder })]
    AppendObj,
    #[sig(instance "AppendLine" (string) -> { SystemTextType::StringBuilder })]
    AppendLineStr,
    #[sig(instance "Insert" (i32, string) -> { SystemTextType::StringBuilder })]
    InsertStr,
    #[sig(instance "Append" (bool) -> { SystemTextType::StringBuilder })]
    AppendBool,
    #[sig(instance "Append" (i64) -> { SystemTextType::StringBuilder })]
    AppendI64,
    #[sig(instance "Append" ([char]) -> { SystemTextType::StringBuilder })]
    AppendChars,
    #[sig(instance "Append" (char, i32) -> { SystemTextType::StringBuilder })]
    AppendCharRepeat,
    #[sig(instance "Append" (string, i32, i32) -> { SystemTextType::StringBuilder })]
    AppendSubstring,
    #[sig(instance "AppendLine" () -> { SystemTextType::StringBuilder })]
    AppendLine,
    #[sig(instance "AppendFormat" (string, object) -> { SystemTextType::StringBuilder })]
    AppendFormat,
    #[sig(instance "AppendFormat" (string, object, object) -> { SystemTextType::StringBuilder })]
    AppendFormat2,
    #[sig(instance "AppendFormat" (string, [object]) -> { SystemTextType::StringBuilder })]
    AppendFormatObjects,
    #[sig(instance "Insert" (i32, char) -> { SystemTextType::StringBuilder })]
    InsertChar,
    #[sig(instance "Remove" (i32, i32) -> { SystemTextType::StringBuilder })]
    Remove,
    #[sig(instance "Replace" (string, string) -> { SystemTextType::StringBuilder })]
    Replace,
    #[sig(instance "Replace" (char, char) -> { SystemTextType::StringBuilder })]
    ReplaceChar,
    #[sig(instance "get_Length" () -> i32)]
    GetLength,
    #[sig(instance "set_Length" (i32) -> void)]
    SetLength,
    #[sig(instance "get_Chars" (i32) -> char)]
    GetChars,
    #[sig(instance "set_Chars" (i32, char) -> void)]
    SetChars,
    #[sig(instance "ToString" (i32, i32) -> string)]
    ToStringRange,
    #[sig(instance "Clear" () -> { SystemTextType::StringBuilder })]
    Clear,
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
    #[sig(ctor ".ctor" (i32, i32) -> void)]
    NewCapacityMax,
    #[sig(ctor ".ctor" (string, i32) -> void)]
    NewStrCapacity,
    #[sig(ctor ".ctor" (string, i32, i32, i32) -> void)]
    NewSubstring,
    #[sig(instance "Append" (i8) -> { SystemTextType::StringBuilder })]
    AppendI8,
    #[sig(instance "Append" (u8) -> { SystemTextType::StringBuilder })]
    AppendU8,
    #[sig(instance "Append" (i16) -> { SystemTextType::StringBuilder })]
    AppendI16,
    #[sig(instance "Append" (u16) -> { SystemTextType::StringBuilder })]
    AppendU16,
    #[sig(instance "Append" (u32) -> { SystemTextType::StringBuilder })]
    AppendU32,
    #[sig(instance "Append" (u64) -> { SystemTextType::StringBuilder })]
    AppendU64,
    #[sig(instance "Append" (f32) -> { SystemTextType::StringBuilder })]
    AppendF32,
    #[sig(instance "Append" (f64) -> { SystemTextType::StringBuilder })]
    AppendF64,
    #[sig(instance "Append" ({ SystemTextType::StringBuilder }) -> { SystemTextType::StringBuilder })]
    AppendBuilder,
    #[sig(instance "Append" ([char], i32, i32) -> { SystemTextType::StringBuilder })]
    AppendCharsRange,
    #[sig(instance "Append" ((byref { StringBuilderNestedType::AppendInterpolatedStringHandler })) -> { SystemTextType::StringBuilder })]
    AppendInterpolated,
    #[sig(instance "AppendLine" ((byref { StringBuilderNestedType::AppendInterpolatedStringHandler })) -> { SystemTextType::StringBuilder })]
    AppendLineInterpolated,
    #[sig(instance "AppendFormat" (string, object, object, object) -> { SystemTextType::StringBuilder })]
    AppendFormat3,
    #[sig(instance "AppendFormat" ({ SystemType::IFormatProvider }, string, object) -> { SystemTextType::StringBuilder })]
    AppendFormatProvider,
    #[sig(instance "AppendFormat" ({ SystemType::IFormatProvider }, string, object, object) -> { SystemTextType::StringBuilder })]
    AppendFormatProvider2,
    #[sig(instance "AppendFormat" ({ SystemType::IFormatProvider }, string, object, object, object) -> { SystemTextType::StringBuilder })]
    AppendFormatProvider3,
    #[sig(instance "AppendFormat" ({ SystemType::IFormatProvider }, string, [object]) -> { SystemTextType::StringBuilder })]
    AppendFormatProviderObjects,
    #[sig(instance "Insert" (i32, bool) -> { SystemTextType::StringBuilder })]
    InsertBool,
    #[sig(instance "Insert" (i32, i8) -> { SystemTextType::StringBuilder })]
    InsertI8,
    #[sig(instance "Insert" (i32, u8) -> { SystemTextType::StringBuilder })]
    InsertU8,
    #[sig(instance "Insert" (i32, i16) -> { SystemTextType::StringBuilder })]
    InsertI16,
    #[sig(instance "Insert" (i32, u16) -> { SystemTextType::StringBuilder })]
    InsertU16,
    #[sig(instance "Insert" (i32, i32) -> { SystemTextType::StringBuilder })]
    InsertI32,
    #[sig(instance "Insert" (i32, u32) -> { SystemTextType::StringBuilder })]
    InsertU32,
    #[sig(instance "Insert" (i32, i64) -> { SystemTextType::StringBuilder })]
    InsertI64,
    #[sig(instance "Insert" (i32, u64) -> { SystemTextType::StringBuilder })]
    InsertU64,
    #[sig(instance "Insert" (i32, f32) -> { SystemTextType::StringBuilder })]
    InsertF32,
    #[sig(instance "Insert" (i32, f64) -> { SystemTextType::StringBuilder })]
    InsertF64,
    #[sig(instance "Insert" (i32, object) -> { SystemTextType::StringBuilder })]
    InsertObj,
    #[sig(instance "Insert" (i32, [char]) -> { SystemTextType::StringBuilder })]
    InsertChars,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = StringBuilderNestedType::AppendInterpolatedStringHandler, member_of = WellKnownMethod::AppendInterpolatedStringHandler)]
pub enum AppendInterpolatedStringHandlerMethod {
    #[sig(ctor ".ctor" (i32, i32, { SystemTextType::StringBuilder }) -> void)]
    New,
    #[sig(instance "AppendLiteral" (string) -> void)]
    AppendLiteral,
    #[sig(instance "AppendFormatted" (object, i32, string) -> void)]
    AppendFormatted,
    #[sig(instance <T> "AppendFormatted" ((generic T)) -> void)]
    AppendFormattedT,
    #[sig(instance "AppendFormatted" (string) -> void)]
    AppendFormattedStr,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler, member_of = WellKnownMethod::DefaultInterpolatedStringHandler)]
pub enum DefaultInterpolatedStringHandlerMethod {
    #[sig(ctor ".ctor" (i32, i32) -> void)]
    New,
    #[sig(instance "AppendLiteral" (string) -> void)]
    AppendLiteral,
    #[sig(instance "AppendFormatted" (object, i32, string) -> void)]
    AppendFormatted,
    #[sig(instance <T> "AppendFormatted" ((generic T)) -> void)]
    AppendFormattedT,
    #[sig(instance "ToStringAndClear" () -> string)]
    ToStringAndClear,
    #[sig(ctor ".ctor" (i32, i32, { SystemType::IFormatProvider }) -> void)]
    NewProvider,
    #[sig(ctor ".ctor" (i32, i32, { SystemType::IFormatProvider }, (inst { SystemType::Span_1 } char)) -> void)]
    NewProviderBuffer,
    #[sig(instance "AppendFormatted" (string) -> void)]
    AppendFormattedStr,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemTextType::Encoding, member_of = WellKnownMethod::Encoding)]
pub enum EncodingMethod {
    #[sig(static "get_UTF8" () -> { SystemTextType::Encoding })]
    GetUtf8,
    #[sig(static "get_Unicode" () -> { SystemTextType::Encoding })]
    GetUnicode,
    #[sig(static "get_ASCII" () -> { SystemTextType::Encoding })]
    GetAscii,
    #[sig(instance "GetString" ([u8]) -> string)]
    GetString,
    #[sig(instance "GetString" ([u8], i32, i32) -> string)]
    GetStringPart,
    #[sig(instance "GetBytes" (string) -> [u8])]
    GetBytes,
}
