//! A small vocabulary of common BCL methods that carry their signature, so a
//! caller imports e.g. `Console.WriteLine(string)` in one line without writing
//! the [`MethodSig`](crate::dotnet::signature::MethodSig) by hand.
//!
//! Mirrors [`WellKnown`](super::WellKnown): a top-level
//! [`WellKnownMethod`] keyed by declaring type, each wrapping a per-type method
//! sub-enum, all static metadata. Import a member into a module with
//! [`Module::import_well_known_method`](crate::Module::import_well_known_method).
//!
//! Each group is an enum deriving [`MethodRegistry`](crate::MethodRegistry),
//! `#[registry(on = <WellKnown>, member_of = WellKnownMethod::Group)]`, with a
//! line per method, `#[sig(static|instance|ctor "<.NET name>" (params) -> ret)]`
//! (see the derive for the full type syntax: primitives such as `void`, `i32`
//! or `string`, a named type `{ <WellKnown> }`, arrays, by-refs and generic
//! instances). The groups are folded into [`WellKnownMethod`] by the
//! `well_known_methods_aggregate!` invocation.

use super::{
    ActivatorMethod, AsyncTaskMethodBuilderMethod, AsyncTaskMethodBuilderTMethod,
    AsyncVoidMethodBuilderMethod, AwaitableNestedType, ConfiguredTaskAwaitableMethod,
    ConfiguredTaskAwaitableTMethod, ConfiguredTaskAwaiterMethod, ConfiguredTaskAwaiterTMethod,
    DelegateMethod, IAsyncStateMachineMethod, TaskAwaiterMethod, TaskAwaiterTMethod,
    TaskCompletionSourceTMethod, YieldAwaitableMethod, YieldAwaiterMethod,
};
use super::{
    BooleanMethod, DoubleMethod, Int16Method, SByteMethod, SingleMethod, UInt16Method, UInt64Method,
};
use super::{DateTimeMethod, DecimalMethod, GuidMethod, TimeSpanMethod};
use super::{
    DynamicILInfoMethod, DynamicMethodMethod, ThreadStaticAttributeMethod,
    TypeInitializationExceptionMethod,
};
use super::{
    ListNestedType, StringBuilderNestedType, SystemCollectionsGenericType, SystemCollectionsType,
    SystemDiagnosticsType, SystemGlobalizationType, SystemIoCompressionType, SystemIoType,
    SystemLinqType, SystemNumericsType, SystemReflectionEmitType, SystemReflectionType,
    SystemRuntimeCompilerServicesType, SystemRuntimeInteropServicesType,
    SystemSecurityCryptographyType, SystemTextType, SystemThreadingTasksType, SystemThreadingType,
    SystemType, WellKnown,
};
use crate::MethodRegistry;

// The vocabulary. Each group is a `#[derive(MethodRegistry)]` enum; the
// `well_known_methods_aggregate!` invocation folds them into `WellKnownMethod`.
// Which assembly a declaring type lives in comes from the type
// (`WellKnown::module`), not from here.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Console, member_of = WellKnownMethod::Console)]
pub enum ConsoleMethod {
    #[sig(static "WriteLine" () -> void)]
    WriteLine,
    #[sig(static "WriteLine" (string) -> void)]
    WriteLineStr,
    #[sig(static "WriteLine" (object) -> void)]
    WriteLineObj,
    #[sig(static "WriteLine" (i32) -> void)]
    WriteLineI32,
    #[sig(static "WriteLine" (bool) -> void)]
    WriteLineBool,
    #[sig(static "WriteLine" (char) -> void)]
    WriteLineChar,
    #[sig(static "Write" (string) -> void)]
    WriteStr,
    #[sig(static "ReadLine" () -> string)]
    ReadLine,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Object, member_of = WellKnownMethod::Object)]
pub enum ObjectMethod {
    #[sig(ctor ".ctor" () -> void)]
    Ctor,
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "GetHashCode" () -> i32)]
    GetHashCode,
    #[sig(instance "GetType" () -> { SystemType::Type })]
    GetType,
    #[sig(instance "Equals" (object) -> bool)]
    EqualsObj,
    #[sig(static "ReferenceEquals" (object, object) -> bool)]
    ReferenceEquals,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Type, member_of = WellKnownMethod::Type)]
pub enum TypeMethod {
    #[sig(instance "get_FullName" () -> string)]
    GetFullName,
    #[sig(instance "get_Name" () -> string)]
    GetName,
    #[sig(instance "GetMethod" (string) -> { SystemReflectionType::MethodInfo })]
    GetMethodStr,
    #[sig(static "GetTypeFromHandle" ({ SystemType::RuntimeTypeHandle }) -> { SystemType::Type })]
    GetTypeFromHandle,
    #[sig(instance "GetElementType" () -> { SystemType::Type })]
    GetElementType,
    #[sig(static "GetType" (string) -> { SystemType::Type })]
    GetTypeStatic,
    #[sig(instance "GetMethod" (string, { SystemReflectionType::BindingFlags }) -> { SystemReflectionType::MethodInfo })]
    GetMethodBF,
    #[sig(instance "GetMethods" ({ SystemReflectionType::BindingFlags }) -> [{ SystemReflectionType::MethodInfo }])]
    GetMethodsBF,
    #[sig(static "op_Equality" ({ SystemType::Type }, { SystemType::Type }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::Type }, { SystemType::Type }) -> bool)]
    op_Inequality,
    #[sig(virtual "Equals" ({ SystemType::Type }) -> bool)]
    EqualsType,
    #[sig(virtual "Equals" (object) -> bool)]
    EqualsObject,
    #[sig(virtual "GetHashCode" () -> i32)]
    GetHashCode,
    #[sig(virtual "ToString" () -> string)]
    ToString,
    #[sig(virtual "get_Namespace" () -> string)]
    GetNamespace,
    #[sig(virtual "get_BaseType" () -> { SystemType::Type })]
    GetBaseType,
    #[sig(virtual "get_IsEnum" () -> bool)]
    GetIsEnum,
    #[sig(instance "get_IsValueType" () -> bool)]
    GetIsValueType,
    #[sig(instance "get_IsClass" () -> bool)]
    GetIsClass,
    #[sig(instance "get_IsInterface" () -> bool)]
    GetIsInterface,
    #[sig(instance "get_IsAbstract" () -> bool)]
    GetIsAbstract,
    #[sig(instance "get_IsSealed" () -> bool)]
    GetIsSealed,
    #[sig(instance "get_IsArray" () -> bool)]
    GetIsArray,
    #[sig(virtual "get_IsGenericType" () -> bool)]
    GetIsGenericType,
    #[sig(virtual "get_IsGenericTypeDefinition" () -> bool)]
    GetIsGenericTypeDefinition,
    #[sig(virtual "GetGenericTypeDefinition" () -> { SystemType::Type })]
    GetGenericTypeDefinition,
    #[sig(virtual "GetGenericArguments" () -> [{ SystemType::Type }])]
    GetGenericArguments,
    #[sig(virtual "IsAssignableFrom" ({ SystemType::Type }) -> bool)]
    IsAssignableFrom,
    #[sig(virtual "IsSubclassOf" ({ SystemType::Type }) -> bool)]
    IsSubclassOf,
    #[sig(virtual "IsInstanceOfType" (object) -> bool)]
    IsInstanceOfType,
    #[sig(virtual "MakeGenericType" ([{ SystemType::Type }]) -> { SystemType::Type })]
    MakeGenericType,
    #[sig(virtual "MakeArrayType" () -> { SystemType::Type })]
    MakeArrayType,
    #[sig(virtual "get_TypeHandle" () -> { SystemType::RuntimeTypeHandle })]
    GetTypeHandle,
    #[sig(virtual "get_Assembly" () -> { SystemReflectionType::Assembly })]
    GetAssembly,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::String, member_of = WellKnownMethod::String)]
pub enum StringMethod {
    #[sig(static "Concat" (string, string) -> string)]
    Concat2,
    #[sig(static "Concat" (string, string, string) -> string)]
    Concat3,
    #[sig(static "Format" (string, object) -> string)]
    FormatObj,
    #[sig(static "IsNullOrEmpty" (string) -> bool)]
    IsNullOrEmpty,
    #[sig(instance "Equals" (string) -> bool)]
    EqualsStr,
    #[sig(instance "get_Length" () -> i32)]
    GetLength,
    #[sig(instance "get_Chars" (i32) -> char)]
    GetChars,
    #[sig(instance "Substring" (i32) -> string)]
    SubstringI32,
    #[sig(instance "Substring" (i32, i32) -> string)]
    SubstringLen,
    #[sig(instance "IndexOf" (string) -> i32)]
    IndexOfStr,
    #[sig(instance "StartsWith" (string) -> bool)]
    StartsWith,
    #[sig(instance "EndsWith" (string) -> bool)]
    EndsWith,
    #[sig(instance "Trim" () -> string)]
    Trim,
    #[sig(instance "ToUpper" () -> string)]
    ToUpper,
    #[sig(instance "ToLower" () -> string)]
    ToLower,
    #[sig(instance "Contains" (string) -> bool)]
    ContainsStr,
    #[sig(instance "Replace" (string, string) -> string)]
    ReplaceStr,
    #[sig(static "Intern" (string) -> string)]
    Intern,
    #[sig(instance "ToCharArray" () -> [char])]
    ToCharArray,
    #[sig(instance "ToCharArray" (i32, i32) -> [char])]
    ToCharArrayRange,
    #[sig(ctor ".ctor" ([char]) -> void)]
    NewChars,
    #[sig(ctor ".ctor" ([char], i32, i32) -> void)]
    NewCharsRange,
    #[sig(static "op_Equality" (string, string) -> bool)]
    OpEquality,
    #[sig(static "op_Inequality" (string, string) -> bool)]
    OpInequality,
    #[sig(instance "ToUpperInvariant" () -> string)]
    ToUpperInv,
    #[sig(instance "ToLowerInvariant" () -> string)]
    ToLowerInv,
    #[sig(static "IsNullOrWhiteSpace" (string) -> bool)]
    IsNullOrWhiteSpace,
    #[sig(static "Equals" (string, string) -> bool)]
    EqualsStatic,
    #[sig(instance "Equals" (string, { SystemType::StringComparison }) -> bool)]
    EqualsComparison,
    #[sig(static "CompareOrdinal" (string, string) -> i32)]
    CompareOrdinal,
    #[sig(static "Concat" (object) -> string)]
    ConcatObj,
    #[sig(static "Concat" (object, object) -> string)]
    ConcatObj2,
    #[sig(static "Concat" (string, string, string, string) -> string)]
    Concat4,
    #[sig(static "Concat" ([string]) -> string)]
    ConcatStrings,
    #[sig(static "Concat" ([object]) -> string)]
    ConcatObjects,
    #[sig(static "Format" (string, object, object) -> string)]
    FormatObj2,
    #[sig(static "Format" (string, object, object, object) -> string)]
    FormatObj3,
    #[sig(static "Format" (string, [object]) -> string)]
    FormatObjects,
    #[sig(static "Format" ({ SystemType::IFormatProvider }, string, [object]) -> string)]
    FormatProviderObjects,
    #[sig(static "Join" (string, [string]) -> string)]
    JoinStrings,
    #[sig(static "Join" (string, [object]) -> string)]
    JoinObjects,
    #[sig(static "Join" (char, [string]) -> string)]
    JoinCharStrings,
    #[sig(instance "Split" ([char]) -> [string])]
    SplitChars,
    #[sig(instance "Split" (char, { SystemType::StringSplitOptions }) -> [string])]
    SplitChar,
    #[sig(instance "Split" ([char], { SystemType::StringSplitOptions }) -> [string])]
    SplitCharsOptions,
    #[sig(instance "Split" (string, { SystemType::StringSplitOptions }) -> [string])]
    SplitString,
    #[sig(instance "Split" ([string], { SystemType::StringSplitOptions }) -> [string])]
    SplitStrings,
    #[sig(instance "IndexOf" (char) -> i32)]
    IndexOfChar,
    #[sig(instance "IndexOf" (char, i32) -> i32)]
    IndexOfCharFrom,
    #[sig(instance "IndexOf" (string, i32) -> i32)]
    IndexOfStrFrom,
    #[sig(instance "IndexOf" (string, { SystemType::StringComparison }) -> i32)]
    IndexOfStrComparison,
    #[sig(instance "LastIndexOf" (string) -> i32)]
    LastIndexOfStr,
    #[sig(instance "LastIndexOf" (char) -> i32)]
    LastIndexOfChar,
    #[sig(instance "StartsWith" (char) -> bool)]
    StartsWithChar,
    #[sig(instance "StartsWith" (string, { SystemType::StringComparison }) -> bool)]
    StartsWithComparison,
    #[sig(instance "EndsWith" (char) -> bool)]
    EndsWithChar,
    #[sig(instance "EndsWith" (string, { SystemType::StringComparison }) -> bool)]
    EndsWithComparison,
    #[sig(instance "Contains" (char) -> bool)]
    ContainsChar,
    #[sig(instance "Contains" (string, { SystemType::StringComparison }) -> bool)]
    ContainsComparison,
    #[sig(instance "Replace" (char, char) -> string)]
    ReplaceChar,
    #[sig(instance "Trim" (char) -> string)]
    TrimChar,
    #[sig(instance "Trim" ([char]) -> string)]
    TrimChars,
    #[sig(instance "TrimStart" () -> string)]
    TrimStart,
    #[sig(instance "TrimStart" (char) -> string)]
    TrimStartChar,
    #[sig(instance "TrimStart" ([char]) -> string)]
    TrimStartChars,
    #[sig(instance "TrimEnd" () -> string)]
    TrimEnd,
    #[sig(instance "TrimEnd" (char) -> string)]
    TrimEndChar,
    #[sig(instance "TrimEnd" ([char]) -> string)]
    TrimEndChars,
    #[sig(instance "PadLeft" (i32) -> string)]
    PadLeft,
    #[sig(instance "PadLeft" (i32, char) -> string)]
    PadLeftChar,
    #[sig(instance "PadRight" (i32) -> string)]
    PadRight,
    #[sig(instance "PadRight" (i32, char) -> string)]
    PadRightChar,
    #[sig(instance "Remove" (i32) -> string)]
    RemoveFrom,
    #[sig(instance "Remove" (i32, i32) -> string)]
    RemoveRange,
    #[sig(instance "Insert" (i32, string) -> string)]
    Insert,
    #[sig(instance "IndexOf" (char, i32, i32) -> i32)]
    IndexOfCharRange,
    #[sig(instance "IndexOf" (string, i32, i32) -> i32)]
    IndexOfStrRange,
    #[sig(instance "IndexOf" (string, i32, { SystemType::StringComparison }) -> i32)]
    IndexOfStrFromComparison,
    #[sig(instance "IndexOf" (string, i32, i32, { SystemType::StringComparison }) -> i32)]
    IndexOfStrRangeComparison,
    #[sig(instance "IndexOf" (char, { SystemType::StringComparison }) -> i32)]
    IndexOfCharComparison,
    #[sig(instance "LastIndexOf" (char, i32) -> i32)]
    LastIndexOfCharFrom,
    #[sig(instance "LastIndexOf" (string, { SystemType::StringComparison }) -> i32)]
    LastIndexOfStrComparison,
    #[sig(instance "Contains" (char, { SystemType::StringComparison }) -> bool)]
    ContainsCharComparison,
    #[sig(static "Equals" (string, string, { SystemType::StringComparison }) -> bool)]
    EqualsStaticComparison,
    #[sig(static "Concat" (object, object, object) -> string)]
    ConcatObj3,
    #[sig(static "Join" (char, [object]) -> string)]
    JoinCharObjects,
    #[sig(static "Format" ({ SystemType::IFormatProvider }, string, object) -> string)]
    FormatProviderObj,
    #[sig(static "Format" ({ SystemType::IFormatProvider }, string, object, object) -> string)]
    FormatProviderObj2,
    #[sig(static "Format" ({ SystemType::IFormatProvider }, string, object, object, object) -> string)]
    FormatProviderObj3,
}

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

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Enum, member_of = WellKnownMethod::Enum)]
pub enum EnumMethod {
    #[sig(instance "HasFlag" ({ SystemType::Enum }) -> bool)]
    HasFlag,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::Stream, member_of = WellKnownMethod::Stream)]
pub enum StreamMethod {
    #[sig(instance "get_Length" () -> i64)]
    GetLength,
    #[sig(instance "ReadByte" () -> i32)]
    ReadByte,
    #[sig(instance "Read" ([u8], i32, i32) -> i32)]
    Read,
    #[sig(instance "Write" ([u8], i32, i32) -> void)]
    Write,
    #[sig(instance "CopyTo" ({ SystemIoType::Stream }) -> void)]
    CopyTo,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::MemoryStream, member_of = WellKnownMethod::MemoryStream)]
pub enum MemoryStreamMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" ([u8]) -> void)]
    NewBytes,
    #[sig(ctor ".ctor" ([u8], bool) -> void)]
    NewFromArrayWritable,
    #[sig(instance "ToArray" () -> [u8])]
    ToArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::BitConverter, member_of = WellKnownMethod::BitConverter)]
pub enum BitConverterMethod {
    #[sig(static "ToInt32" ([u8], i32) -> i32)]
    ToInt32,
    #[sig(static "ToInt64" ([u8], i32) -> i64)]
    ToInt64,
    #[sig(static "ToUInt32" ([u8], i32) -> u32)]
    ToUInt32,
    #[sig(static "ToUInt64" ([u8], i32) -> u64)]
    ToUInt64,
    #[sig(static "ToSingle" ([u8], i32) -> f32)]
    ToSingle,
    #[sig(static "ToDouble" ([u8], i32) -> f64)]
    ToDouble,
    #[sig(static "GetBytes" (i32) -> [u8])]
    GetBytesI32,
    #[sig(static "GetBytes" (i64) -> [u8])]
    GetBytesI64,
    #[sig(static "GetBytes" (bool) -> [u8])]
    GetBytesBool,
    #[sig(static "GetBytes" (char) -> [u8])]
    GetBytesChar,
    #[sig(static "GetBytes" (i16) -> [u8])]
    GetBytesI16,
    #[sig(static "GetBytes" (f64) -> [u8])]
    GetBytesF64,
    #[sig(static "ToInt16" ([u8], i32) -> i16)]
    ToInt16,
    #[sig(static "ToUInt16" ([u8], i32) -> u16)]
    ToUInt16,
    #[sig(static "ToChar" ([u8], i32) -> char)]
    ToChar,
    #[sig(static "ToBoolean" ([u8], i32) -> bool)]
    ToBoolean,
    #[sig(static "ToString" ([u8]) -> string)]
    ToStringBytes,
    #[sig(static "ToString" ([u8], i32, i32) -> string)]
    ToStringRange,
    #[sig(static "DoubleToInt64Bits" (f64) -> i64)]
    DoubleToInt64Bits,
    #[sig(static "Int64BitsToDouble" (i64) -> f64)]
    Int64BitsToDouble,
    #[sig(static "SingleToInt32Bits" (f32) -> i32)]
    SingleToInt32Bits,
    #[sig(static "Int32BitsToSingle" (i32) -> f32)]
    Int32BitsToSingle,
    #[sig(static "GetBytes" (u16) -> [u8])]
    GetBytesU16,
    #[sig(static "GetBytes" (u32) -> [u8])]
    GetBytesU32,
    #[sig(static "GetBytes" (u64) -> [u8])]
    GetBytesU64,
    #[sig(static "GetBytes" (f32) -> [u8])]
    GetBytesF32,
    #[sig(static "ToString" ([u8], i32) -> string)]
    ToStringFrom,
}

/// `System.Numerics.BitOperations`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemNumericsType::BitOperations, member_of = WellKnownMethod::BitOperations)]
pub enum BitOperationsMethod {
    #[sig(static "PopCount" (u32) -> i32)]
    PopCount,
    #[sig(static "PopCount" (u64) -> i32)]
    PopCountU64,
    #[sig(static "LeadingZeroCount" (u32) -> i32)]
    LeadingZeroCount,
    #[sig(static "LeadingZeroCount" (u64) -> i32)]
    LeadingZeroCountU64,
    #[sig(static "TrailingZeroCount" (u32) -> i32)]
    TrailingZeroCount,
    #[sig(static "TrailingZeroCount" (u64) -> i32)]
    TrailingZeroCountU64,
    #[sig(static "Log2" (u32) -> i32)]
    Log2,
    #[sig(static "Log2" (u64) -> i32)]
    Log2U64,
    #[sig(static "RotateLeft" (u32, i32) -> u32)]
    RotateLeft,
    #[sig(static "RotateLeft" (u64, i32) -> u64)]
    RotateLeftU64,
    #[sig(static "RotateRight" (u32, i32) -> u32)]
    RotateRight,
    #[sig(static "RotateRight" (u64, i32) -> u64)]
    RotateRightU64,
    #[sig(static "IsPow2" (i32) -> bool)]
    IsPow2,
    #[sig(static "IsPow2" (u32) -> bool)]
    IsPow2U32,
    #[sig(static "IsPow2" (i64) -> bool)]
    IsPow2I64,
    #[sig(static "IsPow2" (u64) -> bool)]
    IsPow2U64,
}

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
#[registry(on = SystemCollectionsGenericType::IEnumerable_1, member_of = WellKnownMethod::IEnumerableT, type_generics(T))]
pub enum IEnumerableTMethod {
    #[sig(instance "GetEnumerator" () -> (inst { SystemCollectionsGenericType::IEnumerator_1 } (typegeneric T)))]
    GetEnumerator,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::IEnumerator_1, member_of = WellKnownMethod::IEnumeratorT, type_generics(T))]
pub enum IEnumeratorTMethod {
    #[sig(instance "get_Current" () -> (typegeneric T))]
    GetCurrent,
    // `MoveNext` is inherited from the non-generic `IEnumerator`
    // (`IEnumeratorMethod::MoveNext`); `IEnumerator<T>` doesn't declare it.
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::List_1, member_of = WellKnownMethod::ListT, type_generics(T))]
pub enum ListTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
    #[sig(ctor ".ctor" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (typegeneric T))) -> void)]
    NewFrom,
    #[sig(instance "Add" ((typegeneric T)) -> void)]
    Add,
    #[sig(instance "AddRange" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (typegeneric T))) -> void)]
    AddRange,
    #[sig(instance "Insert" (i32, (typegeneric T)) -> void)]
    Insert,
    #[sig(instance "Remove" ((typegeneric T)) -> bool)]
    Remove,
    #[sig(instance "RemoveAt" (i32) -> void)]
    RemoveAt,
    #[sig(instance "get_Item" (i32) -> (typegeneric T))]
    GetItem,
    #[sig(instance "set_Item" (i32, (typegeneric T)) -> void)]
    SetItem,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "IndexOf" ((typegeneric T)) -> i32)]
    IndexOf,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "Reverse" () -> void)]
    Reverse,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(instance "GetEnumerator" () -> (inst { ListNestedType::Enumerator } (typegeneric T)))]
    GetEnumerator,
    #[sig(instance "Sort" () -> void)]
    Sort,
    #[sig(instance "Sort" ((inst { SystemType::Comparison_1 } (typegeneric T))) -> void)]
    SortComparison,
    #[sig(instance "Find" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> (typegeneric T))]
    Find,
    #[sig(instance "FindIndex" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> i32)]
    FindIndex,
    #[sig(instance "FindAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> (inst { SystemCollectionsGenericType::List_1 } (typegeneric T)))]
    FindAll,
    #[sig(instance "Exists" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> bool)]
    Exists,
    #[sig(instance "TrueForAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> bool)]
    TrueForAll,
    #[sig(instance "RemoveAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> i32)]
    RemoveAll,
    #[sig(instance "ForEach" ((inst { SystemType::Action_1 } (typegeneric T))) -> void)]
    ForEach,
    #[sig(instance <TOutput> "ConvertAll" ((inst { SystemType::Converter_2 } (typegeneric T) (generic TOutput))) -> (inst { SystemCollectionsGenericType::List_1 } (generic TOutput)))]
    ConvertAll,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = ListNestedType::Enumerator, member_of = WellKnownMethod::ListEnumerator, type_generics(T))]
pub enum ListEnumeratorMethod {
    #[sig(instance "MoveNext" () -> bool)]
    MoveNext,
    #[sig(instance "get_Current" () -> (typegeneric T))]
    GetCurrent,
    #[sig(instance "Dispose" () -> void)]
    Dispose,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Dictionary_2, member_of = WellKnownMethod::DictionaryT, type_generics(TKey, TValue))]
pub enum DictionaryTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
    #[sig(instance "Add" ((typegeneric TKey), (typegeneric TValue)) -> void)]
    Add,
    #[sig(instance "set_Item" ((typegeneric TKey), (typegeneric TValue)) -> void)]
    SetItem,
    #[sig(instance "get_Item" ((typegeneric TKey)) -> (typegeneric TValue))]
    GetItem,
    #[sig(instance "ContainsKey" ((typegeneric TKey)) -> bool)]
    ContainsKey,
    #[sig(instance "TryGetValue" ((typegeneric TKey), (byref (typegeneric TValue))) -> bool)]
    TryGetValue,
    #[sig(instance "Remove" ((typegeneric TKey)) -> bool)]
    Remove,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::HashSet_1, member_of = WellKnownMethod::HashSetT, type_generics(T))]
pub enum HashSetTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Add" ((typegeneric T)) -> bool)]
    Add,
    #[sig(instance "Remove" ((typegeneric T)) -> bool)]
    Remove,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Queue_1, member_of = WellKnownMethod::QueueT, type_generics(T))]
pub enum QueueTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Enqueue" ((typegeneric T)) -> void)]
    Enqueue,
    #[sig(instance "Dequeue" () -> (typegeneric T))]
    Dequeue,
    #[sig(instance "Peek" () -> (typegeneric T))]
    Peek,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Stack_1, member_of = WellKnownMethod::StackT, type_generics(T))]
pub enum StackTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Push" ((typegeneric T)) -> void)]
    Push,
    #[sig(instance "Pop" () -> (typegeneric T))]
    Pop,
    #[sig(instance "Peek" () -> (typegeneric T))]
    Peek,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingTasksType::Task, member_of = WellKnownMethod::Task)]
pub enum TaskMethod {
    #[sig(instance "Wait" () -> void)]
    Wait,
    #[sig(instance "GetAwaiter" () -> { SystemRuntimeCompilerServicesType::TaskAwaiter })]
    GetAwaiter,
    #[sig(instance "ConfigureAwait" (bool) -> { SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable })]
    ConfigureAwait,
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "get_IsCompletedSuccessfully" () -> bool)]
    get_IsCompletedSuccessfully,
    #[sig(instance "get_IsFaulted" () -> bool)]
    get_IsFaulted,
    #[sig(instance "get_IsCanceled" () -> bool)]
    get_IsCanceled,
    #[sig(instance "get_Status" () -> { SystemThreadingTasksType::TaskStatus })]
    get_Status,
    #[sig(instance "get_Exception" () -> { SystemType::AggregateException })]
    get_Exception,
    #[sig(static "get_CompletedTask" () -> { SystemThreadingTasksType::Task })]
    get_CompletedTask,
    #[sig(static <TResult> "FromResult" ((generic TResult)) -> (inst { SystemThreadingTasksType::Task_1 } (generic TResult)))]
    FromResult,
    #[sig(static "FromException" ({ SystemType::Exception }) -> { SystemThreadingTasksType::Task })]
    FromException,
    #[sig(static "FromCanceled" ({ SystemThreadingType::CancellationToken }) -> { SystemThreadingTasksType::Task })]
    FromCanceled,
    #[sig(static "Delay" (i32) -> { SystemThreadingTasksType::Task })]
    Delay,
    #[sig(static "Delay" ({ SystemType::TimeSpan }) -> { SystemThreadingTasksType::Task })]
    DelayTimeSpan,
    #[sig(static "Yield" () -> { SystemRuntimeCompilerServicesType::YieldAwaitable })]
    Yield,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingTasksType::Task_1, member_of = WellKnownMethod::TaskT, type_generics(T))]
pub enum TaskTMethod {
    #[sig(instance "get_Result" () -> (typegeneric T))]
    GetResult,
    #[sig(instance "GetAwaiter" () -> (inst { SystemRuntimeCompilerServicesType::TaskAwaiter_1 } (typegeneric T)))]
    GetAwaiter,
    #[sig(instance "ConfigureAwait" (bool) -> (inst { SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1 } (typegeneric T)))]
    ConfigureAwait,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::ArgIterator, member_of = WellKnownMethod::ArgIterator)]
pub enum ArgIteratorMethod {
    #[sig(ctor ".ctor" ({ SystemType::RuntimeArgumentHandle }) -> void)]
    Ctor,
    #[sig(instance "GetRemainingCount" () -> i32)]
    GetRemainingCount,
    #[sig(instance "GetNextArg" () -> { SystemType::TypedReference })]
    GetNextArg,
    #[sig(instance "End" () -> void)]
    End,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Monitor, member_of = WellKnownMethod::Monitor)]
pub enum MonitorMethod {
    #[sig(static "Enter" (object) -> void)]
    Enter,
    #[sig(static "Exit" (object) -> void)]
    Exit,
    #[sig(static "Enter" (object, (byref bool)) -> void)]
    EnterTaken,
    #[sig(static "TryEnter" (object) -> bool)]
    TryEnter,
    #[sig(static "IsEntered" (object) -> bool)]
    IsEntered,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Interlocked, member_of = WellKnownMethod::Interlocked)]
pub enum InterlockedMethod {
    #[sig(static "Increment" ((byref i32)) -> i32)]
    Increment,
    #[sig(static "Increment" ((byref i64)) -> i64)]
    IncrementI64,
    #[sig(static "Decrement" ((byref i32)) -> i32)]
    Decrement,
    #[sig(static "Decrement" ((byref i64)) -> i64)]
    DecrementI64,
    #[sig(static "Add" ((byref i32), i32) -> i32)]
    Add,
    #[sig(static "Add" ((byref i64), i64) -> i64)]
    AddI64,
    #[sig(static "Exchange" ((byref i32), i32) -> i32)]
    Exchange,
    #[sig(static "Exchange" ((byref i64), i64) -> i64)]
    ExchangeI64,
    #[sig(static "Exchange" ((byref object), object) -> object)]
    ExchangeObject,
    #[sig(static <T> "Exchange" ((byref (generic T)), (generic T)) -> (generic T))]
    ExchangeT,
    #[sig(static "CompareExchange" ((byref i32), i32, i32) -> i32)]
    CompareExchange,
    #[sig(static "CompareExchange" ((byref i64), i64, i64) -> i64)]
    CompareExchangeI64,
    #[sig(static "CompareExchange" ((byref object), object, object) -> object)]
    CompareExchangeObject,
    #[sig(static <T> "CompareExchange" ((byref (generic T)), (generic T), (generic T)) -> (generic T))]
    CompareExchangeT,
    #[sig(static "Read" ((byref i64)) -> i64)]
    Read,
    #[sig(static "MemoryBarrier" () -> void)]
    MemoryBarrier,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Thread, member_of = WellKnownMethod::Thread)]
pub enum ThreadMethod {
    #[sig(static "MemoryBarrier" () -> void)]
    MemoryBarrier,
    #[sig(static "Sleep" (i32) -> void)]
    Sleep,
    #[sig(static "SpinWait" (i32) -> void)]
    SpinWait,
    #[sig(static "Yield" () -> bool)]
    Yield,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Volatile, member_of = WellKnownMethod::Volatile)]
pub enum VolatileMethod {
    #[sig(static "Read" ((byref i32)) -> i32)]
    Read,
    #[sig(static "Read" ((byref i64)) -> i64)]
    ReadI64,
    #[sig(static <T> "Read" ((byref (generic T))) -> (generic T))]
    ReadT,
    #[sig(static "Write" ((byref i32), i32) -> void)]
    Write,
    #[sig(static "Write" ((byref i64), i64) -> void)]
    WriteI64,
    #[sig(static <T> "Write" ((byref (generic T)), (generic T)) -> void)]
    WriteT,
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

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Math, member_of = WellKnownMethod::Math)]
pub enum MathMethod {
    #[sig(static "Max" (i32, i32) -> i32)]
    MaxI32,
    #[sig(static "Min" (i32, i32) -> i32)]
    MinI32,
    #[sig(static "Abs" (i32) -> i32)]
    AbsI32,
    #[sig(static "Sign" (i32) -> i32)]
    SignI32,
    #[sig(static "Floor" (f64) -> f64)]
    Floor,
    #[sig(static "Ceiling" (f64) -> f64)]
    Ceiling,
    #[sig(static "Round" (f64) -> f64)]
    Round,
    #[sig(static "Truncate" (f64) -> f64)]
    Truncate,
    #[sig(static "Sqrt" (f64) -> f64)]
    Sqrt,
    #[sig(static "Pow" (f64, f64) -> f64)]
    Pow,
    #[sig(static "Max" (i64, i64) -> i64)]
    MaxI64,
    #[sig(static "Max" (f64, f64) -> f64)]
    MaxF64,
    #[sig(static "Max" (u32, u32) -> u32)]
    MaxU32,
    #[sig(static "Min" (i64, i64) -> i64)]
    MinI64,
    #[sig(static "Min" (f64, f64) -> f64)]
    MinF64,
    #[sig(static "Min" (u32, u32) -> u32)]
    MinU32,
    #[sig(static "Abs" (i64) -> i64)]
    AbsI64,
    #[sig(static "Abs" (f64) -> f64)]
    AbsF64,
    #[sig(static "Sign" (f64) -> i32)]
    SignF64,
    #[sig(static "Clamp" (i32, i32, i32) -> i32)]
    ClampI32,
    #[sig(static "Clamp" (f64, f64, f64) -> f64)]
    ClampF64,
    #[sig(static "DivRem" (i32, i32, (byref i32)) -> i32)]
    DivRemI32,
    #[sig(static "DivRem" (i64, i64, (byref i64)) -> i64)]
    DivRemI64,
    #[sig(static "BigMul" (i32, i32) -> i64)]
    BigMul,
    #[sig(static "Round" (f64, i32) -> f64)]
    RoundDigits,
    #[sig(static "Round" (f64, { SystemType::MidpointRounding }) -> f64)]
    RoundMode,
    #[sig(static "Round" (f64, i32, { SystemType::MidpointRounding }) -> f64)]
    RoundDigitsMode,
    #[sig(static "Abs" (i16) -> i16)]
    AbsI16,
    #[sig(static "Abs" (i8) -> i8)]
    AbsI8,
    #[sig(static "Abs" (f32) -> f32)]
    AbsF32,
    #[sig(static "Clamp" (u8, u8, u8) -> u8)]
    ClampU8,
    #[sig(static "Clamp" (i16, i16, i16) -> i16)]
    ClampI16,
    #[sig(static "Clamp" (i64, i64, i64) -> i64)]
    ClampI64,
    #[sig(static "Clamp" (i8, i8, i8) -> i8)]
    ClampI8,
    #[sig(static "Clamp" (f32, f32, f32) -> f32)]
    ClampF32,
    #[sig(static "Clamp" (u16, u16, u16) -> u16)]
    ClampU16,
    #[sig(static "Clamp" (u32, u32, u32) -> u32)]
    ClampU32,
    #[sig(static "Clamp" (u64, u64, u64) -> u64)]
    ClampU64,
    #[sig(static "Max" (u8, u8) -> u8)]
    MaxU8,
    #[sig(static "Max" (i16, i16) -> i16)]
    MaxI16,
    #[sig(static "Max" (i8, i8) -> i8)]
    MaxI8,
    #[sig(static "Max" (f32, f32) -> f32)]
    MaxF32,
    #[sig(static "Max" (u16, u16) -> u16)]
    MaxU16,
    #[sig(static "Max" (u64, u64) -> u64)]
    MaxU64,
    #[sig(static "Min" (u8, u8) -> u8)]
    MinU8,
    #[sig(static "Min" (i16, i16) -> i16)]
    MinI16,
    #[sig(static "Min" (i8, i8) -> i8)]
    MinI8,
    #[sig(static "Min" (f32, f32) -> f32)]
    MinF32,
    #[sig(static "Min" (u16, u16) -> u16)]
    MinU16,
    #[sig(static "Min" (u64, u64) -> u64)]
    MinU64,
    #[sig(static "Sign" (i16) -> i32)]
    SignI16,
    #[sig(static "Sign" (i64) -> i32)]
    SignI64,
    #[sig(static "Sign" (i8) -> i32)]
    SignI8,
    #[sig(static "Sign" (f32) -> i32)]
    SignF32,
    #[sig(static "Min" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    MinDecimal,
    #[sig(static "Max" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    MaxDecimal,
    #[sig(static "Abs" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    AbsDecimal,
    #[sig(static "Sign" ({ SystemType::Decimal }) -> i32)]
    SignDecimal,
    #[sig(static "Round" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    RoundDecimal,
    #[sig(static "Round" ({ SystemType::Decimal }, i32) -> { SystemType::Decimal })]
    RoundDecimalDigits,
    #[sig(static "Round" ({ SystemType::Decimal }, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundDecimalMode,
    #[sig(static "Round" ({ SystemType::Decimal }, i32, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundDecimalDigitsMode,
    #[sig(static "Floor" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    FloorDecimal,
    #[sig(static "Ceiling" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    CeilingDecimal,
    #[sig(static "Truncate" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    TruncateDecimal,
    #[sig(static "Clamp" ({ SystemType::Decimal }, { SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    ClampDecimal,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Convert, member_of = WellKnownMethod::Convert)]
pub enum ConvertMethod {
    #[sig(static "ToString" (object) -> string)]
    ToStringObj,
    #[sig(static "ToInt32" (string) -> i32)]
    ToInt32Str,
    #[sig(static "ToInt64" (string) -> i64)]
    ToInt64Str,
    #[sig(static "ToBoolean" (string) -> bool)]
    ToBooleanStr,
    #[sig(static "FromBase64String" (string) -> [u8])]
    FromBase64String,
    #[sig(static "ToBase64String" ([u8]) -> string)]
    ToBase64String,
    #[sig(static "ToString" (i32) -> string)]
    ToStringI32,
    #[sig(static "ToString" (i32, i32) -> string)]
    ToStringBase,
    #[sig(static "ToInt32" (f64) -> i32)]
    ToInt32F64,
    #[sig(static "ToInt32" (i64) -> i32)]
    ToInt32I64,
    #[sig(static "ToInt32" (string, i32) -> i32)]
    ToInt32Base,
    #[sig(static "ToInt64" (string, i32) -> i64)]
    ToInt64Base,
    #[sig(static "ToInt32" (object) -> i32)]
    ToInt32Obj,
    #[sig(static "ToInt64" (object) -> i64)]
    ToInt64Obj,
    #[sig(static "ToByte" (string) -> u8)]
    ToByteStr,
    #[sig(static "ToByte" (i32) -> u8)]
    ToByteI32,
    #[sig(static "ToSByte" (string) -> i8)]
    ToSByteStr,
    #[sig(static "ToInt16" (string) -> i16)]
    ToInt16Str,
    #[sig(static "ToUInt16" (string) -> u16)]
    ToUInt16Str,
    #[sig(static "ToUInt32" (string) -> u32)]
    ToUInt32Str,
    #[sig(static "ToUInt64" (string) -> u64)]
    ToUInt64Str,
    #[sig(static "ToChar" (i32) -> char)]
    ToCharI32,
    #[sig(static "ToDouble" (i32) -> f64)]
    ToDoubleI32,
    #[sig(static "ToSingle" (f64) -> f32)]
    ToSingleF64,
    #[sig(static "ToSingle" (i32) -> f32)]
    ToSingleI32,
    #[sig(static "ToSingle" (object) -> f32)]
    ToSingleObj,
    #[sig(static "ToSingle" (string) -> f32)]
    ToSingleStr,
    #[sig(static "ToBase64String" ([u8], i32, i32) -> string)]
    ToBase64StringRange,
    #[sig(static "FromBase64CharArray" ([char], i32, i32) -> [u8])]
    FromBase64CharArray,
    #[sig(static "ToBoolean" (bool) -> bool)]
    ToBooleanBool,
    #[sig(static "ToBoolean" (u8) -> bool)]
    ToBooleanU8,
    #[sig(static "ToBoolean" (char) -> bool)]
    ToBooleanChar,
    #[sig(static "ToBoolean" (f64) -> bool)]
    ToBooleanF64,
    #[sig(static "ToBoolean" (i16) -> bool)]
    ToBooleanI16,
    #[sig(static "ToBoolean" (i32) -> bool)]
    ToBooleanI32,
    #[sig(static "ToBoolean" (i64) -> bool)]
    ToBooleanI64,
    #[sig(static "ToBoolean" (object) -> bool)]
    ToBooleanObj,
    #[sig(static "ToBoolean" (object, { SystemType::IFormatProvider }) -> bool)]
    ToBooleanObjProvider,
    #[sig(static "ToBoolean" (i8) -> bool)]
    ToBooleanI8,
    #[sig(static "ToBoolean" (f32) -> bool)]
    ToBooleanF32,
    #[sig(static "ToBoolean" (string, { SystemType::IFormatProvider }) -> bool)]
    ToBooleanStrProvider,
    #[sig(static "ToBoolean" (u16) -> bool)]
    ToBooleanU16,
    #[sig(static "ToBoolean" (u32) -> bool)]
    ToBooleanU32,
    #[sig(static "ToBoolean" (u64) -> bool)]
    ToBooleanU64,
    #[sig(static "ToByte" (bool) -> u8)]
    ToByteBool,
    #[sig(static "ToByte" (u8) -> u8)]
    ToByteU8,
    #[sig(static "ToByte" (char) -> u8)]
    ToByteChar,
    #[sig(static "ToByte" (f64) -> u8)]
    ToByteF64,
    #[sig(static "ToByte" (i16) -> u8)]
    ToByteI16,
    #[sig(static "ToByte" (i64) -> u8)]
    ToByteI64,
    #[sig(static "ToByte" (object) -> u8)]
    ToByteObj,
    #[sig(static "ToByte" (object, { SystemType::IFormatProvider }) -> u8)]
    ToByteObjProvider,
    #[sig(static "ToByte" (i8) -> u8)]
    ToByteI8,
    #[sig(static "ToByte" (f32) -> u8)]
    ToByteF32,
    #[sig(static "ToByte" (string, { SystemType::IFormatProvider }) -> u8)]
    ToByteStrProvider,
    #[sig(static "ToByte" (string, i32) -> u8)]
    ToByteStrBase,
    #[sig(static "ToByte" (u16) -> u8)]
    ToByteU16,
    #[sig(static "ToByte" (u32) -> u8)]
    ToByteU32,
    #[sig(static "ToByte" (u64) -> u8)]
    ToByteU64,
    #[sig(static "ToChar" (bool) -> char)]
    ToCharBool,
    #[sig(static "ToChar" (u8) -> char)]
    ToCharU8,
    #[sig(static "ToChar" (char) -> char)]
    ToCharChar,
    #[sig(static "ToChar" (f64) -> char)]
    ToCharF64,
    #[sig(static "ToChar" (i16) -> char)]
    ToCharI16,
    #[sig(static "ToChar" (i64) -> char)]
    ToCharI64,
    #[sig(static "ToChar" (object) -> char)]
    ToCharObj,
    #[sig(static "ToChar" (object, { SystemType::IFormatProvider }) -> char)]
    ToCharObjProvider,
    #[sig(static "ToChar" (i8) -> char)]
    ToCharI8,
    #[sig(static "ToChar" (f32) -> char)]
    ToCharF32,
    #[sig(static "ToChar" (string) -> char)]
    ToCharStr,
    #[sig(static "ToChar" (string, { SystemType::IFormatProvider }) -> char)]
    ToCharStrProvider,
    #[sig(static "ToChar" (u16) -> char)]
    ToCharU16,
    #[sig(static "ToChar" (u32) -> char)]
    ToCharU32,
    #[sig(static "ToChar" (u64) -> char)]
    ToCharU64,
    #[sig(static "ToDouble" (bool) -> f64)]
    ToDoubleBool,
    #[sig(static "ToDouble" (u8) -> f64)]
    ToDoubleU8,
    #[sig(static "ToDouble" (char) -> f64)]
    ToDoubleChar,
    #[sig(static "ToDouble" (f64) -> f64)]
    ToDoubleF64,
    #[sig(static "ToDouble" (i16) -> f64)]
    ToDoubleI16,
    #[sig(static "ToDouble" (i64) -> f64)]
    ToDoubleI64,
    #[sig(static "ToDouble" (object) -> f64)]
    ToDoubleObj,
    #[sig(static "ToDouble" (object, { SystemType::IFormatProvider }) -> f64)]
    ToDoubleObjProvider,
    #[sig(static "ToDouble" (i8) -> f64)]
    ToDoubleI8,
    #[sig(static "ToDouble" (f32) -> f64)]
    ToDoubleF32,
    #[sig(static "ToDouble" (string) -> f64)]
    ToDoubleStr,
    #[sig(static "ToDouble" (string, { SystemType::IFormatProvider }) -> f64)]
    ToDoubleStrProvider,
    #[sig(static "ToDouble" (u16) -> f64)]
    ToDoubleU16,
    #[sig(static "ToDouble" (u32) -> f64)]
    ToDoubleU32,
    #[sig(static "ToDouble" (u64) -> f64)]
    ToDoubleU64,
    #[sig(static "ToInt16" (bool) -> i16)]
    ToInt16Bool,
    #[sig(static "ToInt16" (u8) -> i16)]
    ToInt16U8,
    #[sig(static "ToInt16" (char) -> i16)]
    ToInt16Char,
    #[sig(static "ToInt16" (f64) -> i16)]
    ToInt16F64,
    #[sig(static "ToInt16" (i16) -> i16)]
    ToInt16I16,
    #[sig(static "ToInt16" (i32) -> i16)]
    ToInt16I32,
    #[sig(static "ToInt16" (i64) -> i16)]
    ToInt16I64,
    #[sig(static "ToInt16" (object) -> i16)]
    ToInt16Obj,
    #[sig(static "ToInt16" (object, { SystemType::IFormatProvider }) -> i16)]
    ToInt16ObjProvider,
    #[sig(static "ToInt16" (i8) -> i16)]
    ToInt16I8,
    #[sig(static "ToInt16" (f32) -> i16)]
    ToInt16F32,
    #[sig(static "ToInt16" (string, { SystemType::IFormatProvider }) -> i16)]
    ToInt16StrProvider,
    #[sig(static "ToInt16" (string, i32) -> i16)]
    ToInt16StrBase,
    #[sig(static "ToInt16" (u16) -> i16)]
    ToInt16U16,
    #[sig(static "ToInt16" (u32) -> i16)]
    ToInt16U32,
    #[sig(static "ToInt16" (u64) -> i16)]
    ToInt16U64,
    #[sig(static "ToInt32" (bool) -> i32)]
    ToInt32Bool,
    #[sig(static "ToInt32" (u8) -> i32)]
    ToInt32U8,
    #[sig(static "ToInt32" (char) -> i32)]
    ToInt32Char,
    #[sig(static "ToInt32" (i16) -> i32)]
    ToInt32I16,
    #[sig(static "ToInt32" (i32) -> i32)]
    ToInt32I32,
    #[sig(static "ToInt32" (object, { SystemType::IFormatProvider }) -> i32)]
    ToInt32ObjProvider,
    #[sig(static "ToInt32" (i8) -> i32)]
    ToInt32I8,
    #[sig(static "ToInt32" (f32) -> i32)]
    ToInt32F32,
    #[sig(static "ToInt32" (string, { SystemType::IFormatProvider }) -> i32)]
    ToInt32StrProvider,
    #[sig(static "ToInt32" (u16) -> i32)]
    ToInt32U16,
    #[sig(static "ToInt32" (u32) -> i32)]
    ToInt32U32,
    #[sig(static "ToInt32" (u64) -> i32)]
    ToInt32U64,
    #[sig(static "ToInt64" (bool) -> i64)]
    ToInt64Bool,
    #[sig(static "ToInt64" (u8) -> i64)]
    ToInt64U8,
    #[sig(static "ToInt64" (char) -> i64)]
    ToInt64Char,
    #[sig(static "ToInt64" (f64) -> i64)]
    ToInt64F64,
    #[sig(static "ToInt64" (i16) -> i64)]
    ToInt64I16,
    #[sig(static "ToInt64" (i32) -> i64)]
    ToInt64I32,
    #[sig(static "ToInt64" (i64) -> i64)]
    ToInt64I64,
    #[sig(static "ToInt64" (object, { SystemType::IFormatProvider }) -> i64)]
    ToInt64ObjProvider,
    #[sig(static "ToInt64" (i8) -> i64)]
    ToInt64I8,
    #[sig(static "ToInt64" (f32) -> i64)]
    ToInt64F32,
    #[sig(static "ToInt64" (string, { SystemType::IFormatProvider }) -> i64)]
    ToInt64StrProvider,
    #[sig(static "ToInt64" (u16) -> i64)]
    ToInt64U16,
    #[sig(static "ToInt64" (u32) -> i64)]
    ToInt64U32,
    #[sig(static "ToInt64" (u64) -> i64)]
    ToInt64U64,
    #[sig(static "ToSByte" (bool) -> i8)]
    ToSByteBool,
    #[sig(static "ToSByte" (u8) -> i8)]
    ToSByteU8,
    #[sig(static "ToSByte" (char) -> i8)]
    ToSByteChar,
    #[sig(static "ToSByte" (f64) -> i8)]
    ToSByteF64,
    #[sig(static "ToSByte" (i16) -> i8)]
    ToSByteI16,
    #[sig(static "ToSByte" (i32) -> i8)]
    ToSByteI32,
    #[sig(static "ToSByte" (i64) -> i8)]
    ToSByteI64,
    #[sig(static "ToSByte" (object) -> i8)]
    ToSByteObj,
    #[sig(static "ToSByte" (object, { SystemType::IFormatProvider }) -> i8)]
    ToSByteObjProvider,
    #[sig(static "ToSByte" (i8) -> i8)]
    ToSByteI8,
    #[sig(static "ToSByte" (f32) -> i8)]
    ToSByteF32,
    #[sig(static "ToSByte" (string, { SystemType::IFormatProvider }) -> i8)]
    ToSByteStrProvider,
    #[sig(static "ToSByte" (string, i32) -> i8)]
    ToSByteStrBase,
    #[sig(static "ToSByte" (u16) -> i8)]
    ToSByteU16,
    #[sig(static "ToSByte" (u32) -> i8)]
    ToSByteU32,
    #[sig(static "ToSByte" (u64) -> i8)]
    ToSByteU64,
    #[sig(static "ToString" (bool) -> string)]
    ToStringBool,
    #[sig(static "ToString" (bool, { SystemType::IFormatProvider }) -> string)]
    ToStringBoolProvider,
    #[sig(static "ToString" (u8) -> string)]
    ToStringU8,
    #[sig(static "ToString" (u8, { SystemType::IFormatProvider }) -> string)]
    ToStringU8Provider,
    #[sig(static "ToString" (u8, i32) -> string)]
    ToStringU8Base,
    #[sig(static "ToString" (char) -> string)]
    ToStringChar,
    #[sig(static "ToString" (char, { SystemType::IFormatProvider }) -> string)]
    ToStringCharProvider,
    #[sig(static "ToString" (f64) -> string)]
    ToStringF64,
    #[sig(static "ToString" (f64, { SystemType::IFormatProvider }) -> string)]
    ToStringF64Provider,
    #[sig(static "ToString" (i16) -> string)]
    ToStringI16,
    #[sig(static "ToString" (i16, { SystemType::IFormatProvider }) -> string)]
    ToStringI16Provider,
    #[sig(static "ToString" (i16, i32) -> string)]
    ToStringI16Base,
    #[sig(static "ToString" (i32, { SystemType::IFormatProvider }) -> string)]
    ToStringI32Provider,
    #[sig(static "ToString" (i64) -> string)]
    ToStringI64,
    #[sig(static "ToString" (i64, { SystemType::IFormatProvider }) -> string)]
    ToStringI64Provider,
    #[sig(static "ToString" (i64, i32) -> string)]
    ToStringI64Base,
    #[sig(static "ToString" (object, { SystemType::IFormatProvider }) -> string)]
    ToStringObjProvider,
    #[sig(static "ToString" (i8) -> string)]
    ToStringI8,
    #[sig(static "ToString" (i8, { SystemType::IFormatProvider }) -> string)]
    ToStringI8Provider,
    #[sig(static "ToString" (f32) -> string)]
    ToStringF32,
    #[sig(static "ToString" (f32, { SystemType::IFormatProvider }) -> string)]
    ToStringF32Provider,
    #[sig(static "ToString" (string) -> string)]
    ToStringStr,
    #[sig(static "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringStrProvider,
    #[sig(static "ToString" (u16) -> string)]
    ToStringU16,
    #[sig(static "ToString" (u16, { SystemType::IFormatProvider }) -> string)]
    ToStringU16Provider,
    #[sig(static "ToString" (u32) -> string)]
    ToStringU32,
    #[sig(static "ToString" (u32, { SystemType::IFormatProvider }) -> string)]
    ToStringU32Provider,
    #[sig(static "ToString" (u64) -> string)]
    ToStringU64,
    #[sig(static "ToString" (u64, { SystemType::IFormatProvider }) -> string)]
    ToStringU64Provider,
    #[sig(static "ToUInt16" (bool) -> u16)]
    ToUInt16Bool,
    #[sig(static "ToUInt16" (u8) -> u16)]
    ToUInt16U8,
    #[sig(static "ToUInt16" (char) -> u16)]
    ToUInt16Char,
    #[sig(static "ToUInt16" (f64) -> u16)]
    ToUInt16F64,
    #[sig(static "ToUInt16" (i16) -> u16)]
    ToUInt16I16,
    #[sig(static "ToUInt16" (i32) -> u16)]
    ToUInt16I32,
    #[sig(static "ToUInt16" (i64) -> u16)]
    ToUInt16I64,
    #[sig(static "ToUInt16" (object) -> u16)]
    ToUInt16Obj,
    #[sig(static "ToUInt16" (object, { SystemType::IFormatProvider }) -> u16)]
    ToUInt16ObjProvider,
    #[sig(static "ToUInt16" (i8) -> u16)]
    ToUInt16I8,
    #[sig(static "ToUInt16" (f32) -> u16)]
    ToUInt16F32,
    #[sig(static "ToUInt16" (string, { SystemType::IFormatProvider }) -> u16)]
    ToUInt16StrProvider,
    #[sig(static "ToUInt16" (string, i32) -> u16)]
    ToUInt16StrBase,
    #[sig(static "ToUInt16" (u16) -> u16)]
    ToUInt16U16,
    #[sig(static "ToUInt16" (u32) -> u16)]
    ToUInt16U32,
    #[sig(static "ToUInt16" (u64) -> u16)]
    ToUInt16U64,
    #[sig(static "ToUInt32" (bool) -> u32)]
    ToUInt32Bool,
    #[sig(static "ToUInt32" (u8) -> u32)]
    ToUInt32U8,
    #[sig(static "ToUInt32" (char) -> u32)]
    ToUInt32Char,
    #[sig(static "ToUInt32" (f64) -> u32)]
    ToUInt32F64,
    #[sig(static "ToUInt32" (i16) -> u32)]
    ToUInt32I16,
    #[sig(static "ToUInt32" (i32) -> u32)]
    ToUInt32I32,
    #[sig(static "ToUInt32" (i64) -> u32)]
    ToUInt32I64,
    #[sig(static "ToUInt32" (object) -> u32)]
    ToUInt32Obj,
    #[sig(static "ToUInt32" (object, { SystemType::IFormatProvider }) -> u32)]
    ToUInt32ObjProvider,
    #[sig(static "ToUInt32" (i8) -> u32)]
    ToUInt32I8,
    #[sig(static "ToUInt32" (f32) -> u32)]
    ToUInt32F32,
    #[sig(static "ToUInt32" (string, { SystemType::IFormatProvider }) -> u32)]
    ToUInt32StrProvider,
    #[sig(static "ToUInt32" (string, i32) -> u32)]
    ToUInt32StrBase,
    #[sig(static "ToUInt32" (u16) -> u32)]
    ToUInt32U16,
    #[sig(static "ToUInt32" (u32) -> u32)]
    ToUInt32U32,
    #[sig(static "ToUInt32" (u64) -> u32)]
    ToUInt32U64,
    #[sig(static "ToUInt64" (bool) -> u64)]
    ToUInt64Bool,
    #[sig(static "ToUInt64" (u8) -> u64)]
    ToUInt64U8,
    #[sig(static "ToUInt64" (char) -> u64)]
    ToUInt64Char,
    #[sig(static "ToUInt64" (f64) -> u64)]
    ToUInt64F64,
    #[sig(static "ToUInt64" (i16) -> u64)]
    ToUInt64I16,
    #[sig(static "ToUInt64" (i32) -> u64)]
    ToUInt64I32,
    #[sig(static "ToUInt64" (i64) -> u64)]
    ToUInt64I64,
    #[sig(static "ToUInt64" (object) -> u64)]
    ToUInt64Obj,
    #[sig(static "ToUInt64" (object, { SystemType::IFormatProvider }) -> u64)]
    ToUInt64ObjProvider,
    #[sig(static "ToUInt64" (i8) -> u64)]
    ToUInt64I8,
    #[sig(static "ToUInt64" (f32) -> u64)]
    ToUInt64F32,
    #[sig(static "ToUInt64" (string, { SystemType::IFormatProvider }) -> u64)]
    ToUInt64StrProvider,
    #[sig(static "ToUInt64" (string, i32) -> u64)]
    ToUInt64StrBase,
    #[sig(static "ToUInt64" (u16) -> u64)]
    ToUInt64U16,
    #[sig(static "ToUInt64" (u32) -> u64)]
    ToUInt64U32,
    #[sig(static "ToUInt64" (u64) -> u64)]
    ToUInt64U64,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Environment, member_of = WellKnownMethod::Environment)]
pub enum EnvironmentMethod {
    #[sig(static "get_NewLine" () -> string)]
    GetNewLine,
    #[sig(static "get_MachineName" () -> string)]
    GetMachineName,
    #[sig(static "get_ProcessorCount" () -> i32)]
    GetProcessorCount,
    #[sig(static "GetEnvironmentVariable" (string) -> string)]
    GetEnvironmentVariableStr,
    #[sig(static "Exit" (i32) -> void)]
    Exit,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::GC, member_of = WellKnownMethod::Gc)]
pub enum GcMethod {
    #[sig(static "Collect" () -> void)]
    Collect,
    #[sig(static "Collect" (i32) -> void)]
    CollectGen,
    #[sig(static "SuppressFinalize" (object) -> void)]
    SuppressFinalize,
    #[sig(static "TryStartNoGCRegion" (i64) -> bool)]
    TryStartNoGCRegion,
    #[sig(static "EndNoGCRegion" () -> void)]
    EndNoGCRegion,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::Marshal, member_of = WellKnownMethod::Marshal)]
pub enum MarshalMethod {
    #[sig(static "PtrToStringAuto" (nint) -> string)]
    PtrToStringAuto,
    #[sig(static "StringToCoTaskMemUni" (string) -> nint)]
    StringToCoTaskMemUni,
    #[sig(static "FreeCoTaskMem" (nint) -> void)]
    FreeCoTaskMem,
    #[sig(static "UnsafeAddrOfPinnedArrayElement" ({ SystemType::Array }, i32) -> nint)]
    UnsafeAddrOfPinnedArrayElement,
    #[sig(static "ReadInt32" (nint, i32) -> i32)]
    ReadInt32,
    #[sig(static "WriteInt32" (nint, i32, i32) -> void)]
    WriteInt32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::RuntimeInformation,
           member_of = WellKnownMethod::RuntimeInformation)]
pub enum RuntimeInformationMethod {
    #[sig(static "IsOSPlatform" ({ SystemRuntimeInteropServicesType::OSPlatform }) -> bool)]
    IsOSPlatform,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::OSPlatform,
           member_of = WellKnownMethod::OSPlatform)]
pub enum OSPlatformMethod {
    #[sig(static "get_Windows" () -> { SystemRuntimeInteropServicesType::OSPlatform })]
    GetWindows,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Array, member_of = WellKnownMethod::Array)]
pub enum ArrayMethod {
    #[sig(instance "get_Length" () -> i32)]
    GetLength,
    #[sig(static "Copy" ({ SystemType::Array }, { SystemType::Array }, i32) -> void)]
    Copy,
    #[sig(static "Copy" ({ SystemType::Array }, i32, { SystemType::Array }, i32, i32) -> void)]
    CopyRange,
    #[sig(static "Clear" ({ SystemType::Array }, i32, i32) -> void)]
    Clear,
    #[sig(static "Reverse" ({ SystemType::Array }) -> void)]
    Reverse,
    #[sig(static <T> "IndexOf" ([(generic T)], (generic T)) -> i32)]
    IndexOf,
    #[sig(static <T> "Resize" ((byref [(generic T)]), i32) -> void)]
    Resize,
    #[sig(static <T> "Empty" () -> [(generic T)])]
    Empty,
    #[sig(static <T> "Fill" ([(generic T)], (generic T)) -> void)]
    Fill,
    #[sig(virtual "Clone" () -> object)]
    Clone,
    #[sig(static <T> "Sort" ([(generic T)]) -> void)]
    Sort,
    #[sig(static <T> "Sort" ([(generic T)], (inst { SystemType::Comparison_1 } (generic T))) -> void)]
    SortComparison,
    #[sig(static "CreateInstance" ({ SystemType::Type }, i32) -> { SystemType::Array })]
    CreateInstance,
    #[sig(static "Reverse" ({ SystemType::Array }, i32, i32) -> void)]
    ReverseRange,
    #[sig(static "IndexOf" ({ SystemType::Array }, object) -> i32)]
    IndexOfObject,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemLinqType::Enumerable, member_of = WellKnownMethod::Enumerable)]
pub enum EnumerableMethod {
    #[sig(static <TSource> "Where" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Where,
    #[sig(static <TSource, TResult> "Select" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TResult))) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TResult)))]
    Select,
    #[sig(static <TSource, TKey> "OrderBy" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    OrderBy,
    #[sig(static <TSource, TKey> "OrderByDescending" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    OrderByDescending,
    #[sig(static <TSource, TKey> "ThenBy" ((inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    ThenBy,
    #[sig(static <TSource, TKey> "ThenByDescending" ((inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    ThenByDescending,
    #[sig(static <TSource> "ToList" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (inst { SystemCollectionsGenericType::List_1 } (generic TSource)))]
    ToList,
    #[sig(static <TSource> "ToArray" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> [(generic TSource)])]
    ToArray,
    #[sig(static <TSource, TKey> "ToDictionary" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemCollectionsGenericType::Dictionary_2 } (generic TKey) (generic TSource)))]
    ToDictionary,
    #[sig(static <TSource> "Count" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> i32)]
    Count,
    #[sig(static <TSource> "Count" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> i32)]
    CountPredicate,
    #[sig(static <TSource> "Any" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> bool)]
    Any,
    #[sig(static <TSource> "Any" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> bool)]
    AnyPredicate,
    #[sig(static <TSource> "All" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> bool)]
    All,
    #[sig(static <TSource> "First" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    First,
    #[sig(static <TSource> "First" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (generic TSource))]
    FirstPredicate,
    #[sig(static <TSource> "FirstOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    FirstOrDefault,
    #[sig(static <TSource> "FirstOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (generic TSource))]
    FirstOrDefaultPredicate,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } i32)) -> i32)]
    SumInt32,
    #[sig(static <TSource> "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) i32)) -> i32)]
    SumSelectorInt32,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } i64)) -> i64)]
    SumInt64,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } f64)) -> f64)]
    SumDouble,
    #[sig(static <TSource> "LongCount" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> i64)]
    LongCount,
    #[sig(static <TSource> "Contains" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (generic TSource)) -> bool)]
    Contains,
    #[sig(static <TSource> "ElementAt" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (generic TSource))]
    ElementAt,
    #[sig(static <TSource> "ElementAtOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (generic TSource))]
    ElementAtOrDefault,
    #[sig(static <TSource> "Last" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Last,
    #[sig(static <TSource> "LastOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    LastOrDefault,
    #[sig(static <TSource> "Min" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Min,
    #[sig(static <TSource> "Max" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Max,
    #[sig(static <TSource> "Reverse" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Reverse,
    #[sig(static <TSource> "Skip" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Skip,
    #[sig(static <TSource> "Take" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Take,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Exception, member_of = WellKnownMethod::Exception)]
pub enum ExceptionMethod {
    #[sig(instance "get_HResult" () -> i32)]
    GetHResult,
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (string) -> void)]
    NewMessage,
    #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
    NewInner,
    #[sig(virtual "get_Message" () -> string)]
    GetMessage,
}

/// The constructors every BCL exception type has: `()`, `(string)` and
/// `(string, Exception)`. The single string is the message, except on
/// `ArgumentNullException`, `ArgumentOutOfRangeException` and
/// `ObjectDisposedException`, where it names the parameter or object.
macro_rules! exception_constructors {
    ($($ty:ident => $group:ident),* $(,)?) => {$(
        #[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
        #[allow(non_camel_case_types, missing_docs)]
        #[registry(on = SystemType::$ty, member_of = WellKnownMethod::$ty)]
        pub enum $group {
            #[sig(ctor ".ctor" () -> void)]
            New,
            #[sig(ctor ".ctor" (string) -> void)]
            NewMessage,
            #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
            NewInner,
        }

        impl From<$group> for ExceptionConstructorKind {
            fn from(method: $group) -> Self {
                match method {
                    $group::New => Self::New,
                    $group::NewMessage => Self::NewMessage,
                    $group::NewInner => Self::NewInner,
                }
            }
        }
    )*

        impl TryFrom<WellKnownMethod> for ExceptionConstructor {
            type Error = WellKnownMethod;

            /// The exception constructor `method` is, whatever its exception type.
            fn try_from(method: WellKnownMethod) -> Result<Self, Self::Error> {
                let (exception, kind) = match method {
                    WellKnownMethod::Exception(ExceptionMethod::New) => {
                        (SystemType::Exception, ExceptionConstructorKind::New)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewMessage) => {
                        (SystemType::Exception, ExceptionConstructorKind::NewMessage)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewInner) => {
                        (SystemType::Exception, ExceptionConstructorKind::NewInner)
                    }
                    $(WellKnownMethod::$ty(m) => (SystemType::$ty, m.into()),)*
                    other => return Err(other),
                };
                Ok(Self { exception, kind })
            }
        }

        impl ExceptionConstructor {
            /// The catalog method for this constructor, or `None` when the catalog
            /// has no constructors for `exception`.
            pub fn method(self) -> Option<WellKnownMethod> {
                use ExceptionConstructorKind as K;
                Some(match self.exception {
                    SystemType::Exception => WellKnownMethod::Exception(match self.kind {
                        K::New => ExceptionMethod::New,
                        K::NewMessage => ExceptionMethod::NewMessage,
                        K::NewInner => ExceptionMethod::NewInner,
                    }),
                    $(SystemType::$ty => WellKnownMethod::$ty(match self.kind {
                        K::New => $group::New,
                        K::NewMessage => $group::NewMessage,
                        K::NewInner => $group::NewInner,
                    }),)*
                    _ => return None,
                })
            }
        }
    };
}

/// A constructor of a BCL exception type, by its exception type and its shape,
/// so one match handles the same constructor of every exception type.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ExceptionConstructor {
    /// The exception type it constructs.
    pub exception: SystemType,
    /// Which of its constructors it is.
    pub kind: ExceptionConstructorKind,
}

/// The constructors every BCL exception type has.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ExceptionConstructorKind {
    /// `()`: the type's default message.
    New,
    /// `(string)`: the message, or the parameter or object name on
    /// `ArgumentNullException`, `ArgumentOutOfRangeException` and
    /// `ObjectDisposedException`.
    NewMessage,
    /// `(string message, Exception inner)`.
    NewInner,
}

exception_constructors! {
    SystemException => SystemExceptionMethod,
    AggregateException => AggregateExceptionMethod,
    ArgumentException => ArgumentExceptionMethod,
    ArgumentNullException => ArgumentNullExceptionMethod,
    ArgumentOutOfRangeException => ArgumentOutOfRangeExceptionMethod,
    InvalidOperationException => InvalidOperationExceptionMethod,
    NotSupportedException => NotSupportedExceptionMethod,
    NotImplementedException => NotImplementedExceptionMethod,
    FormatException => FormatExceptionMethod,
    NullReferenceException => NullReferenceExceptionMethod,
    IndexOutOfRangeException => IndexOutOfRangeExceptionMethod,
    InvalidCastException => InvalidCastExceptionMethod,
    ArithmeticException => ArithmeticExceptionMethod,
    OverflowException => OverflowExceptionMethod,
    DivideByZeroException => DivideByZeroExceptionMethod,
    TimeoutException => TimeoutExceptionMethod,
    ObjectDisposedException => ObjectDisposedExceptionMethod,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::Assembly, member_of = WellKnownMethod::Assembly)]
pub enum AssemblyMethod {
    #[sig(static "GetExecutingAssembly" () -> { SystemReflectionType::Assembly })]
    GetExecutingAssembly,
    #[sig(instance "get_Location" () -> string)]
    GetLocation,
    #[sig(static "LoadFrom" (string) -> { SystemReflectionType::Assembly })]
    LoadFrom,
    #[sig(instance "GetName" () -> { SystemReflectionType::AssemblyName })]
    GetName,
    #[sig(instance "GetType" (string) -> { SystemType::Type })]
    GetTypeStr,
    #[sig(instance "GetTypes" () -> [{ SystemType::Type }])]
    GetTypes,
    #[sig(instance "GetManifestResourceStream" (string) -> { SystemIoType::Stream })]
    GetManifestResourceStream,
    #[sig(static "Load" ([u8]) -> { SystemReflectionType::Assembly })]
    LoadBytes,
    #[sig(virtual "get_EntryPoint" () -> { SystemReflectionType::MethodInfo })]
    GetEntryPoint,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::MethodBase, member_of = WellKnownMethod::MethodBase)]
pub enum MethodBaseMethod {
    #[sig(instance "get_MethodHandle" () -> { SystemType::RuntimeMethodHandle })]
    GetMethodHandle,
    #[sig(instance "GetParameters" () -> [{ SystemReflectionType::ParameterInfo }])]
    GetParameters,
    #[sig(instance "get_IsGenericMethodDefinition" () -> bool)]
    GetIsGenericMethodDefinition,
    #[sig(static "GetMethodFromHandle" ({ SystemType::RuntimeMethodHandle }) -> { SystemReflectionType::MethodBase })]
    GetMethodFromHandle,
    #[sig(static "GetMethodFromHandle" ({ SystemType::RuntimeMethodHandle }, { SystemType::RuntimeTypeHandle }) -> { SystemReflectionType::MethodBase })]
    GetMethodFromHandleGeneric,
    #[sig(instance "Invoke" (object, [object]) -> object)]
    Invoke,
    /// `Invoke(object obj, BindingFlags invokeAttr, Binder binder, object[] parameters, CultureInfo culture)`:
    /// with [`BindingFlags::DO_NOT_WRAP_EXCEPTIONS`](super::BindingFlags::DO_NOT_WRAP_EXCEPTIONS),
    /// an exception the method throws isn't wrapped.
    #[sig(virtual "Invoke" (object, { SystemReflectionType::BindingFlags }, { SystemReflectionType::Binder }, [object], { SystemGlobalizationType::CultureInfo }) -> object)]
    InvokeWithBinder,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::ConstructorInfo, member_of = WellKnownMethod::ConstructorInfo)]
pub enum ConstructorInfoMethod {
    #[sig(instance "Invoke" ([object]) -> object)]
    Invoke,
    /// `Invoke(BindingFlags invokeAttr, Binder binder, object[] parameters, CultureInfo culture)`.
    #[sig(virtual "Invoke" ({ SystemReflectionType::BindingFlags }, { SystemReflectionType::Binder }, [object], { SystemGlobalizationType::CultureInfo }) -> object)]
    InvokeWithBinder,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::FieldInfo, member_of = WellKnownMethod::FieldInfo)]
pub enum FieldInfoMethod {
    #[sig(static "GetFieldFromHandle" ({ SystemType::RuntimeFieldHandle }) -> { SystemReflectionType::FieldInfo })]
    GetFieldFromHandle,
    #[sig(static "GetFieldFromHandle" ({ SystemType::RuntimeFieldHandle }, { SystemType::RuntimeTypeHandle }) -> { SystemReflectionType::FieldInfo })]
    GetFieldFromHandleGeneric,
    #[sig(instance "GetValue" (object) -> object)]
    GetValue,
    #[sig(instance "SetValue" (object, object) -> void)]
    SetValue,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::ParameterInfo, member_of = WellKnownMethod::ParameterInfo)]
pub enum ParameterInfoMethod {
    #[sig(instance "get_ParameterType" () -> { SystemType::Type })]
    GetParameterType,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::RuntimeMethodHandle, member_of = WellKnownMethod::RuntimeMethodHandle)]
pub enum RuntimeMethodHandleMethod {
    #[sig(instance "GetFunctionPointer" () -> nint)]
    GetFunctionPointer,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::RuntimeHelpers, member_of = WellKnownMethod::RuntimeHelpers)]
pub enum RuntimeHelpersMethod {
    #[sig(static "PrepareMethod" ({ SystemType::RuntimeMethodHandle }) -> void)]
    PrepareMethod,
    #[sig(static "InitializeArray" ({ SystemType::Array }, { SystemType::RuntimeFieldHandle }) -> void)]
    InitializeArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Buffer, member_of = WellKnownMethod::Buffer)]
pub enum BufferMethod {
    #[sig(static "ByteLength" ({ SystemType::Array }) -> i32)]
    ByteLength,
    #[sig(static "GetByte" ({ SystemType::Array }, i32) -> u8)]
    GetByte,
    #[sig(static "SetByte" ({ SystemType::Array }, i32, u8) -> void)]
    SetByte,
    #[sig(static "BlockCopy" ({ SystemType::Array }, i32, { SystemType::Array }, i32, i32) -> void)]
    BlockCopy,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::SHA256, member_of = WellKnownMethod::Sha256)]
pub enum Sha256Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::SHA256 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::SHA1, member_of = WellKnownMethod::Sha1)]
pub enum Sha1Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::SHA1 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::MD5, member_of = WellKnownMethod::Md5)]
pub enum Md5Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::MD5 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::HashAlgorithm, member_of = WellKnownMethod::HashAlgorithm)]
pub enum HashAlgorithmMethod {
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoCompressionType::DeflateStream, member_of = WellKnownMethod::DeflateStream)]
pub enum DeflateStreamMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }) -> void)]
    New,
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }, bool) -> void)]
    NewLeaveOpen,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoCompressionType::GZipStream, member_of = WellKnownMethod::GZipStream)]
pub enum GZipStreamMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }) -> void)]
    New,
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }, bool) -> void)]
    NewLeaveOpen,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::HashAlgorithmName, member_of = WellKnownMethod::HashAlgorithmName)]
pub enum HashAlgorithmNameMethod {
    #[sig(static "get_SHA256" () -> { SystemSecurityCryptographyType::HashAlgorithmName })]
    GetSha256,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::RSASignaturePadding, member_of = WellKnownMethod::RsaSignaturePadding)]
pub enum RsaSignaturePaddingMethod {
    #[sig(static "get_Pkcs1" () -> { SystemSecurityCryptographyType::RSASignaturePadding })]
    GetPkcs1,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::RSA, member_of = WellKnownMethod::Rsa)]
pub enum RsaMethod {
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::RSA })]
    Create,
    #[sig(instance "FromXmlString" (string) -> void)]
    FromXmlString,
    #[sig(instance "VerifyHash" ([u8], [u8], { SystemSecurityCryptographyType::HashAlgorithmName }, { SystemSecurityCryptographyType::RSASignaturePadding }) -> bool)]
    VerifyHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemDiagnosticsType::Debugger, member_of = WellKnownMethod::Debugger)]
pub enum DebuggerMethod {
    #[sig(static "get_IsAttached" () -> bool)]
    GetIsAttached,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::StreamReader, member_of = WellKnownMethod::StreamReader)]
pub enum StreamReaderMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }) -> void)]
    NewStream,
    #[sig(instance "ReadToEnd" () -> string)]
    ReadToEnd,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::File, member_of = WellKnownMethod::File)]
pub enum FileMethod {
    #[sig(static "ReadAllBytes" (string) -> [u8])]
    ReadAllBytes,
    #[sig(static "ReadAllText" (string) -> string)]
    ReadAllText,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::AppDomain, member_of = WellKnownMethod::AppDomain)]
pub enum AppDomainMethod {
    #[sig(static "get_CurrentDomain" () -> { SystemType::AppDomain })]
    GetCurrentDomain,
    #[sig(instance "GetAssemblies" () -> [{ SystemReflectionType::Assembly }])]
    GetAssemblies,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::AssemblyName, member_of = WellKnownMethod::AssemblyName)]
pub enum AssemblyNameMethod {
    #[sig(instance "get_Name" () -> string)]
    GetName,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionType::MemberInfo, member_of = WellKnownMethod::MemberInfo)]
pub enum MemberInfoMethod {
    // `MemberInfo.Name` is an *abstract* property, so it must be invoked with
    // `callvirt`; marking it `virtual` makes `call_kind()` `Virtual` even on the
    // bare-import path (which uses `call_kind()` directly, not `default_call_kind`).
    // A plain `call` to it is invalid IL ("Bad IL format").
    #[sig(virtual "get_Name" () -> string)]
    GetName,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::ArrayList, member_of = WellKnownMethod::ArrayList)]
pub enum ArrayListMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Add" (object) -> i32)]
    Add,
    #[sig(instance "ToArray" () -> [object])]
    ToArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::IEnumerable, member_of = WellKnownMethod::IEnumerable)]
pub enum IEnumerableMethod {
    #[sig(instance "GetEnumerator" () -> { SystemCollectionsType::IEnumerator })]
    GetEnumerator,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::IEnumerator, member_of = WellKnownMethod::IEnumerator)]
pub enum IEnumeratorMethod {
    #[sig(instance "MoveNext" () -> bool)]
    MoveNext,
    #[sig(instance "get_Current" () -> object)]
    GetCurrent,
    // `IEnumerator.Reset` is an interface method, so `virtual` → `callvirt`.
    #[sig(virtual "Reset" () -> void)]
    Reset,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::IDisposable, member_of = WellKnownMethod::IDisposable)]
pub enum IDisposableMethod {
    // `IDisposable.Dispose` is an interface method, so `virtual` → `callvirt`.
    #[sig(virtual "Dispose" () -> void)]
    Dispose,
}

well_known_methods_aggregate! {
    Console(ConsoleMethod) on SystemType::Console,
    Object(ObjectMethod) on SystemType::Object,
    Type(TypeMethod) on SystemType::Type,
    String(StringMethod) on SystemType::String,
    Int32(Int32Method) on SystemType::Int32,
    Int64(Int64Method) on SystemType::Int64,
    UInt32(UInt32Method) on SystemType::UInt32,
    Byte(ByteMethod) on SystemType::Byte,
    SByte(SByteMethod) on SystemType::SByte,
    Int16(Int16Method) on SystemType::Int16,
    UInt16(UInt16Method) on SystemType::UInt16,
    UInt64(UInt64Method) on SystemType::UInt64,
    Double(DoubleMethod) on SystemType::Double,
    Single(SingleMethod) on SystemType::Single,
    Boolean(BooleanMethod) on SystemType::Boolean,
    Char(CharMethod) on SystemType::Char,
    Enum(EnumMethod) on SystemType::Enum,
    Stream(StreamMethod) on SystemIoType::Stream,
    MemoryStream(MemoryStreamMethod) on SystemIoType::MemoryStream,
    BitConverter(BitConverterMethod) on SystemType::BitConverter,
    StringBuilder(StringBuilderMethod) on SystemTextType::StringBuilder,
    AppendInterpolatedStringHandler(AppendInterpolatedStringHandlerMethod) on StringBuilderNestedType::AppendInterpolatedStringHandler,
    DefaultInterpolatedStringHandler(DefaultInterpolatedStringHandlerMethod) on SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler,
    IEnumerableT(IEnumerableTMethod) on SystemCollectionsGenericType::IEnumerable_1,
    IEnumeratorT(IEnumeratorTMethod) on SystemCollectionsGenericType::IEnumerator_1,
    ListT(ListTMethod) on SystemCollectionsGenericType::List_1,
    DictionaryT(DictionaryTMethod) on SystemCollectionsGenericType::Dictionary_2,
    ListEnumerator(ListEnumeratorMethod) on ListNestedType::Enumerator,
    HashSetT(HashSetTMethod) on SystemCollectionsGenericType::HashSet_1,
    QueueT(QueueTMethod) on SystemCollectionsGenericType::Queue_1,
    StackT(StackTMethod) on SystemCollectionsGenericType::Stack_1,
    Task(TaskMethod) on SystemThreadingTasksType::Task,
    TaskT(TaskTMethod) on SystemThreadingTasksType::Task_1,
    TaskCompletionSourceT(TaskCompletionSourceTMethod) on SystemThreadingTasksType::TaskCompletionSource_1,
    AsyncTaskMethodBuilder(AsyncTaskMethodBuilderMethod) on SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder,
    AsyncTaskMethodBuilderT(AsyncTaskMethodBuilderTMethod) on SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder_1,
    AsyncVoidMethodBuilder(AsyncVoidMethodBuilderMethod) on SystemRuntimeCompilerServicesType::AsyncVoidMethodBuilder,
    IAsyncStateMachine(IAsyncStateMachineMethod) on SystemRuntimeCompilerServicesType::IAsyncStateMachine,
    TaskAwaiter(TaskAwaiterMethod) on SystemRuntimeCompilerServicesType::TaskAwaiter,
    TaskAwaiterT(TaskAwaiterTMethod) on SystemRuntimeCompilerServicesType::TaskAwaiter_1,
    ConfiguredTaskAwaitable(ConfiguredTaskAwaitableMethod) on SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable,
    ConfiguredTaskAwaitableT(ConfiguredTaskAwaitableTMethod) on SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1,
    ConfiguredTaskAwaiter(ConfiguredTaskAwaiterMethod) on AwaitableNestedType::ConfiguredTaskAwaiter,
    ConfiguredTaskAwaiterT(ConfiguredTaskAwaiterTMethod) on AwaitableNestedType::ConfiguredTaskAwaiter_1,
    YieldAwaitable(YieldAwaitableMethod) on SystemRuntimeCompilerServicesType::YieldAwaitable,
    YieldAwaiter(YieldAwaiterMethod) on AwaitableNestedType::YieldAwaiter,
    Activator(ActivatorMethod) on SystemType::Activator,
    Delegate(DelegateMethod) on SystemType::Delegate,
    ArgIterator(ArgIteratorMethod) on SystemType::ArgIterator,
    Monitor(MonitorMethod) on SystemThreadingType::Monitor,
    Interlocked(InterlockedMethod) on SystemThreadingType::Interlocked,
    Thread(ThreadMethod) on SystemThreadingType::Thread,
    Volatile(VolatileMethod) on SystemThreadingType::Volatile,
    Encoding(EncodingMethod) on SystemTextType::Encoding,
    Math(MathMethod) on SystemType::Math,
    Decimal(DecimalMethod) on SystemType::Decimal,
    DateTime(DateTimeMethod) on SystemType::DateTime,
    TimeSpan(TimeSpanMethod) on SystemType::TimeSpan,
    Guid(GuidMethod) on SystemType::Guid,
    Convert(ConvertMethod) on SystemType::Convert,
    Environment(EnvironmentMethod) on SystemType::Environment,
    Gc(GcMethod) on SystemType::GC,
    Marshal(MarshalMethod) on SystemRuntimeInteropServicesType::Marshal,
    RuntimeInformation(RuntimeInformationMethod) on SystemRuntimeInteropServicesType::RuntimeInformation,
    OSPlatform(OSPlatformMethod) on SystemRuntimeInteropServicesType::OSPlatform,
    Array(ArrayMethod) on SystemType::Array,
    Enumerable(EnumerableMethod) on SystemLinqType::Enumerable,
    Exception(ExceptionMethod) on SystemType::Exception,
    SystemException(SystemExceptionMethod) on SystemType::SystemException,
    AggregateException(AggregateExceptionMethod) on SystemType::AggregateException,
    ArgumentException(ArgumentExceptionMethod) on SystemType::ArgumentException,
    ArgumentNullException(ArgumentNullExceptionMethod) on SystemType::ArgumentNullException,
    ArgumentOutOfRangeException(ArgumentOutOfRangeExceptionMethod) on SystemType::ArgumentOutOfRangeException,
    InvalidOperationException(InvalidOperationExceptionMethod) on SystemType::InvalidOperationException,
    NotSupportedException(NotSupportedExceptionMethod) on SystemType::NotSupportedException,
    NotImplementedException(NotImplementedExceptionMethod) on SystemType::NotImplementedException,
    FormatException(FormatExceptionMethod) on SystemType::FormatException,
    NullReferenceException(NullReferenceExceptionMethod) on SystemType::NullReferenceException,
    IndexOutOfRangeException(IndexOutOfRangeExceptionMethod) on SystemType::IndexOutOfRangeException,
    InvalidCastException(InvalidCastExceptionMethod) on SystemType::InvalidCastException,
    ArithmeticException(ArithmeticExceptionMethod) on SystemType::ArithmeticException,
    OverflowException(OverflowExceptionMethod) on SystemType::OverflowException,
    DivideByZeroException(DivideByZeroExceptionMethod) on SystemType::DivideByZeroException,
    TimeoutException(TimeoutExceptionMethod) on SystemType::TimeoutException,
    ObjectDisposedException(ObjectDisposedExceptionMethod) on SystemType::ObjectDisposedException,
    Assembly(AssemblyMethod) on SystemReflectionType::Assembly,
    MethodBase(MethodBaseMethod) on SystemReflectionType::MethodBase,
    ConstructorInfo(ConstructorInfoMethod) on SystemReflectionType::ConstructorInfo,
    FieldInfo(FieldInfoMethod) on SystemReflectionType::FieldInfo,
    ParameterInfo(ParameterInfoMethod) on SystemReflectionType::ParameterInfo,
    RuntimeMethodHandle(RuntimeMethodHandleMethod) on SystemType::RuntimeMethodHandle,
    RuntimeHelpers(RuntimeHelpersMethod) on SystemRuntimeCompilerServicesType::RuntimeHelpers,
    Buffer(BufferMethod) on SystemType::Buffer,
    BitOperations(BitOperationsMethod) on SystemNumericsType::BitOperations,
    Sha256(Sha256Method) on SystemSecurityCryptographyType::SHA256,
    Sha1(Sha1Method) on SystemSecurityCryptographyType::SHA1,
    Md5(Md5Method) on SystemSecurityCryptographyType::MD5,
    HashAlgorithm(HashAlgorithmMethod) on SystemSecurityCryptographyType::HashAlgorithm,
    DeflateStream(DeflateStreamMethod) on SystemIoCompressionType::DeflateStream,
    GZipStream(GZipStreamMethod) on SystemIoCompressionType::GZipStream,
    HashAlgorithmName(HashAlgorithmNameMethod) on SystemSecurityCryptographyType::HashAlgorithmName,
    RsaSignaturePadding(RsaSignaturePaddingMethod) on SystemSecurityCryptographyType::RSASignaturePadding,
    Rsa(RsaMethod) on SystemSecurityCryptographyType::RSA,
    Debugger(DebuggerMethod) on SystemDiagnosticsType::Debugger,
    StreamReader(StreamReaderMethod) on SystemIoType::StreamReader,
    File(FileMethod) on SystemIoType::File,
    AppDomain(AppDomainMethod) on SystemType::AppDomain,
    AssemblyName(AssemblyNameMethod) on SystemReflectionType::AssemblyName,
    MemberInfo(MemberInfoMethod) on SystemReflectionType::MemberInfo,
    ArrayList(ArrayListMethod) on SystemCollectionsType::ArrayList,
    IEnumerable(IEnumerableMethod) on SystemCollectionsType::IEnumerable,
    IEnumerator(IEnumeratorMethod) on SystemCollectionsType::IEnumerator,
    IDisposable(IDisposableMethod) on SystemType::IDisposable,
    DynamicMethod(DynamicMethodMethod) on SystemReflectionEmitType::DynamicMethod,
    DynamicILInfo(DynamicILInfoMethod) on SystemReflectionEmitType::DynamicILInfo,
    TypeInitializationException(TypeInitializationExceptionMethod) on SystemType::TypeInitializationException,
    ThreadStaticAttribute(ThreadStaticAttributeMethod) on SystemType::ThreadStaticAttribute,
}

impl WellKnownMethod {
    /// The call kind to invoke this method with when none is given explicitly:
    /// a constructor → [`Ctor`](crate::dotnet::il::CallKind::Ctor) (`newobj`;
    /// a `base(...)` call names its kind itself); a static method →
    /// [`Static`](crate::dotnet::il::CallKind::Static); an
    /// instance method → [`Instance`](crate::dotnet::il::CallKind::Instance)
    /// (a plain `call`) when its declaring type is a value type — `callvirt` is
    /// illegal on a value-type receiver — else
    /// [`Virtual`](crate::dotnet::il::CallKind::Virtual) (`callvirt`).
    pub fn default_call_kind(self) -> crate::dotnet::il::CallKind {
        use crate::dotnet::entries::well_known::TypeName;
        use crate::dotnet::il::CallKind;
        if self.method_name() == ".ctor" {
            CallKind::Ctor
        } else if self.is_instance() {
            if self.declaring().is_value_type() {
                CallKind::Instance
            } else {
                CallKind::Virtual
            }
        } else {
            CallKind::Static
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SystemCollectionsGenericType, WellKnownModule};
    use super::*;
    use crate::dotnet::il::MemberToken;
    use crate::dotnet::module::Module;
    use crate::dotnet::module::{ModuleKind, TargetRuntime};

    /// The assembly a method's declaring type is referenced from, once it's
    /// imported into a new module.
    fn declaring_assembly(runtime: TargetRuntime, method: WellKnownMethod) -> String {
        let mut module = Module::new("Test", ModuleKind::Dll, runtime);
        module.import_well_known_method(method).unwrap();
        let (namespace, name) = method.declaring().full_name();
        let ty = module
            .type_refs
            .iter()
            .find(|t| t.get().namespace == namespace && t.get().name == name)
            .expect("the declaring type was referenced")
            .clone();
        let scope = ty.get().scope.clone();
        match scope {
            Some(crate::dotnet::entries::ResolutionScope::AssemblyRef(a)) => a.get().name.clone(),
            _ => panic!("an assembly scope"),
        }
    }

    #[test]
    fn constructors_emit_newobj() {
        use crate::dotnet::il::{CallKind, EmitCall, Emitter, OpCode};
        let ctor = WellKnownMethod::from(InvalidOperationExceptionMethod::NewMessage);
        assert_eq!(ctor.default_call_kind(), CallKind::Ctor);
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let mut e = Emitter::new();
        e.ldstr("bad state");
        ctor.emit_call(&mut module, &mut e).unwrap();
        let body = e.finish();
        assert_eq!(body.instructions[1].opcode, OpCode::Newobj);
    }

    #[test]
    fn generic_types_are_referenced_with_their_arity() {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        module
            .corlib_type(SystemCollectionsGenericType::List_1)
            .unwrap();
        assert!(
            module
                .type_refs
                .iter()
                .any(|t| t.get().namespace == "System.Collections.Generic"
                    && t.get().name == "List`1"),
            "List<T> is referenced as List`1"
        );
    }

    #[test]
    fn types_outside_corlib_come_from_their_assembly() {
        let write_line = WellKnownMethod::Console(ConsoleMethod::WriteLineStr);
        let marshal = WellKnownMethod::Marshal(MarshalMethod::FreeCoTaskMem);
        let to_string = WellKnownMethod::Object(ObjectMethod::ToString);
        // .NET reference assemblies: Console isn't in System.Runtime.
        assert_eq!(
            declaring_assembly(TargetRuntime::NetCore(9), write_line),
            "System.Console"
        );
        assert_eq!(
            declaring_assembly(TargetRuntime::NetCore(9), marshal),
            "System.Runtime.InteropServices"
        );
        assert_eq!(
            declaring_assembly(TargetRuntime::NetCore(9), to_string),
            "System.Runtime"
        );
        // System.Private.CoreLib doesn't have Console either.
        assert_eq!(
            declaring_assembly(TargetRuntime::NetCoreImplementation(9), write_line),
            "System.Console"
        );
        // The System.Collections types are in System.Runtime, not their
        // namespace's System.Collections.
        let array_list = WellKnownMethod::ArrayList(ArrayListMethod::New);
        assert_eq!(
            array_list.declaring().module(),
            WellKnownModule::SystemRuntime
        );
        assert_eq!(
            declaring_assembly(TargetRuntime::NetCore(9), array_list),
            "System.Runtime"
        );
        // .NET Framework: everything is in mscorlib.
        assert_eq!(
            declaring_assembly(TargetRuntime::NetFramework, write_line),
            "mscorlib"
        );
    }

    #[test]
    fn resolves_common_methods() {
        let mut module = Module::new(
            "Test",
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(8),
        );
        for m in [
            WellKnownMethod::Console(ConsoleMethod::WriteLineStr),
            WellKnownMethod::Console(ConsoleMethod::ReadLine),
            WellKnownMethod::Object(ObjectMethod::ToString),
            // Class-typed return (System.Type), built with the module.
            WellKnownMethod::Object(ObjectMethod::GetType),
            // Class-typed return (System.Reflection.MethodInfo).
            WellKnownMethod::Type(TypeMethod::GetMethodStr),
            WellKnownMethod::Type(TypeMethod::GetFullName),
            WellKnownMethod::String(StringMethod::FormatObj),
            WellKnownMethod::String(StringMethod::ReplaceStr),
            // Constructor + class-typed parameter/return (StringBuilder).
            WellKnownMethod::StringBuilder(StringBuilderMethod::NewStr),
            WellKnownMethod::StringBuilder(StringBuilderMethod::AppendLineStr),
            WellKnownMethod::Math(MathMethod::AbsI32),
            WellKnownMethod::Convert(ConvertMethod::ToInt32Str),
            WellKnownMethod::Environment(EnvironmentMethod::GetMachineName),
            WellKnownMethod::Gc(GcMethod::SuppressFinalize),
            // nint parameter.
            WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto),
            // Value-type parameter (RuntimeMethodHandle).
            WellKnownMethod::RuntimeHelpers(RuntimeHelpersMethod::PrepareMethod),
            // Value-type return (RuntimeMethodHandle).
            WellKnownMethod::MethodBase(MethodBaseMethod::GetMethodHandle),
            // nint return.
            WellKnownMethod::RuntimeMethodHandle(RuntimeMethodHandleMethod::GetFunctionPointer),
            // Value-type parameter (BindingFlags), string.
            WellKnownMethod::Type(TypeMethod::GetMethodBF),
            // Array return.
            WellKnownMethod::AppDomain(AppDomainMethod::GetAssemblies),
            WellKnownMethod::Type(TypeMethod::GetMethodsBF),
            WellKnownMethod::MethodBase(MethodBaseMethod::GetParameters),
            // Reflection invocation / handle resolution / field access.
            WellKnownMethod::MethodBase(MethodBaseMethod::Invoke),
            WellKnownMethod::MethodBase(MethodBaseMethod::GetMethodFromHandle),
            WellKnownMethod::ConstructorInfo(ConstructorInfoMethod::Invoke),
            WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue),
            WellKnownMethod::FieldInfo(FieldInfoMethod::GetFieldFromHandle),
            // Various.
            WellKnownMethod::Exception(ExceptionMethod::GetHResult),
            WellKnownMethod::Assembly(AssemblyMethod::LoadFrom),
            WellKnownMethod::Assembly(AssemblyMethod::GetName),
            WellKnownMethod::Assembly(AssemblyMethod::GetTypeStr),
            WellKnownMethod::Assembly(AssemblyMethod::GetTypes),
            WellKnownMethod::Marshal(MarshalMethod::StringToCoTaskMemUni),
            WellKnownMethod::Marshal(MarshalMethod::FreeCoTaskMem),
            WellKnownMethod::AssemblyName(AssemblyNameMethod::GetName),
            WellKnownMethod::MemberInfo(MemberInfoMethod::GetName),
            WellKnownMethod::AppDomain(AppDomainMethod::GetCurrentDomain),
            WellKnownMethod::String(StringMethod::OpEquality),
            // Constructor, object param, array-of-object return.
            WellKnownMethod::ArrayList(ArrayListMethod::New),
            WellKnownMethod::ArrayList(ArrayListMethod::Add),
            WellKnownMethod::ArrayList(ArrayListMethod::ToArray),
            // Interface methods with a class-typed return.
            WellKnownMethod::IEnumerable(IEnumerableMethod::GetEnumerator),
            WellKnownMethod::IEnumerator(IEnumeratorMethod::MoveNext),
            WellKnownMethod::IEnumerator(IEnumeratorMethod::GetCurrent),
            // Hashing: static factory/HashData and the inherited ComputeHash.
            WellKnownMethod::Sha256(Sha256Method::HashData),
            WellKnownMethod::Sha256(Sha256Method::Create),
            WellKnownMethod::Sha1(Sha1Method::HashData),
            WellKnownMethod::Md5(Md5Method::HashData),
            WellKnownMethod::HashAlgorithm(HashAlgorithmMethod::ComputeHash),
            // Compression: the decompressing-stream ctors (Stream, CompressionMode).
            WellKnownMethod::DeflateStream(DeflateStreamMethod::New),
            WellKnownMethod::GZipStream(GZipStreamMethod::New),
        ] {
            let token = module
                .import_well_known_method(m)
                .expect("well-known method resolves");
            assert!(matches!(
                token,
                MemberToken::MemberRef(_) | MemberToken::Method(_)
            ));
        }
    }

    #[test]
    fn reflection_invocation_methods_resolve_and_recognize() {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        // Unambiguously-named reflection members round-trip through recognition.
        for m in [
            WellKnownMethod::MethodBase(MethodBaseMethod::Invoke),
            WellKnownMethod::ConstructorInfo(ConstructorInfoMethod::Invoke),
            WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue),
        ] {
            let token = module.import_well_known_method(m).unwrap();
            assert!(matches!(token, MemberToken::MemberRef(_)));
            assert_eq!(token.well_known_method(), Some(m));
        }
        // MethodBase.Invoke(object, object[]) -> object.
        let invoke = WellKnownMethod::MethodBase(MethodBaseMethod::Invoke);
        assert!(invoke.is_instance());
        assert_eq!(invoke.method_name(), "Invoke");
    }

    #[test]
    fn accessors() {
        let write = WellKnownMethod::Console(ConsoleMethod::WriteLineStr);
        assert_eq!(write.method_name(), "WriteLine");
        assert!(!write.is_instance());
        assert!(WellKnownMethod::Object(ObjectMethod::ToString).is_instance());
        assert!(!WellKnownMethod::Object(ObjectMethod::ReferenceEquals).is_instance());
        // Constructors are instance methods named `.ctor`.
        let ctor = WellKnownMethod::StringBuilder(StringBuilderMethod::NewStr);
        assert_eq!(ctor.method_name(), ".ctor");
        assert!(ctor.is_instance());
        assert_eq!(
            WellKnownMethod::Environment(EnvironmentMethod::GetNewLine).method_name(),
            "get_NewLine"
        );
    }

    #[test]
    fn everyday_codegen_targets_are_catalogued() {
        use crate::dotnet::il::CallKind;

        // Collections: List<T> item/count accessors, Dictionary<K,V> ops.
        assert_eq!(ListTMethod::GetItem.method_name(), "get_Item");
        assert_eq!(ListTMethod::GetItem.param_count(), 1);
        assert_eq!(ListTMethod::GetCount.method_name(), "get_Count");
        assert_eq!(DictionaryTMethod::SetItem.method_name(), "set_Item");
        assert_eq!(DictionaryTMethod::SetItem.param_count(), 2);
        assert_eq!(DictionaryTMethod::ContainsKey.method_name(), "ContainsKey");
        assert!(DictionaryTMethod::ContainsKey.is_instance());

        // Tasks.
        assert_eq!(TaskMethod::Wait.method_name(), "Wait");
        assert_eq!(TaskTMethod::GetResult.method_name(), "get_Result");

        // Monitor's Enter/Exit are static.
        assert!(!MonitorMethod::Enter.is_instance());
        assert!(!MonitorMethod::Exit.is_instance());
        assert_eq!(MonitorMethod::Enter.param_count(), 1);

        // Interface members are `virtual` so they invoke with `callvirt`.
        assert_eq!(IDisposableMethod::Dispose.call_kind(), CallKind::Virtual);
        assert_eq!(IEnumeratorMethod::Reset.call_kind(), CallKind::Virtual);
        // Any instance method of a reference type is called with `callvirt` (a
        // plain `call` of an abstract or interface member is invalid IL); one of a
        // value type with `call`.
        assert_eq!(StreamMethod::Read.call_kind(), CallKind::Virtual);
        assert_eq!(IEnumeratorMethod::MoveNext.call_kind(), CallKind::Virtual);
        assert_eq!(Int32Method::ToString.call_kind(), CallKind::Instance);
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let read = crate::dotnet::entries::well_known::RegistryImport::import_into(
            StreamMethod::Read,
            &mut module,
        )
        .unwrap();
        assert_eq!(read.kind, CallKind::Virtual);

        // The aggregate recognizes a new declaring type + name.
        assert_eq!(
            WellKnownMethod::from_declaring_and_name(
                SystemThreadingType::Monitor.to_well_known(),
                "Enter"
            ),
            Some(WellKnownMethod::Monitor(MonitorMethod::Enter))
        );

        // A non-generic static member imports end to end.
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let token = module
            .import_well_known_method(MonitorMethod::Enter)
            .expect("Monitor.Enter imports");
        assert!(matches!(
            token,
            MemberToken::MemberRef(_) | MemberToken::Method(_)
        ));
    }

    #[test]
    fn nested_well_known_type_imports_and_recognizes() {
        use crate::dotnet::entries::ResolutionScope;

        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        // A method on the nested type System.Text.StringBuilder/AppendInterpolatedStringHandler.
        let token = module
            .import_well_known_method(AppendInterpolatedStringHandlerMethod::AppendLiteral)
            .expect("nested well-known method imports");

        // Its declaring type is referenced as a nested TypeRef: empty namespace,
        // scope = the enclosing StringBuilder TypeRef, Outer/Inner full name.
        let nested = module
            .type_refs
            .iter()
            .find(|t| t.get().name == "AppendInterpolatedStringHandler")
            .expect("the nested type is referenced")
            .clone();
        let nested = nested.get();
        assert_eq!(nested.namespace, "");
        assert_eq!(
            nested.full_name(),
            "System.Text.StringBuilder/AppendInterpolatedStringHandler"
        );
        match &nested.scope {
            Some(ResolutionScope::TypeRef(parent)) => {
                assert_eq!(parent.get().full_name(), "System.Text.StringBuilder");
            }
            other => panic!("nested type must be scoped to its enclosing TypeRef, got {other:?}"),
        }

        // And the imported token recognizes back to the nested well-known method
        // (walking the scope chain: nested TypeRef -> StringBuilder -> corlib).
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::AppendInterpolatedStringHandler(
                AppendInterpolatedStringHandlerMethod::AppendLiteral
            ))
        );
    }

    #[test]
    fn delegate_taking_members_recognize_by_overload() {
        use crate::dotnet::signature::TypeSig;
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int = [TypeSig::INT32];
        for method in [
            WellKnownMethod::Enumerable(EnumerableMethod::Where),
            WellKnownMethod::Enumerable(EnumerableMethod::Count),
            WellKnownMethod::Enumerable(EnumerableMethod::CountPredicate),
            WellKnownMethod::Enumerable(EnumerableMethod::OrderBy),
        ] {
            let method_args: &[TypeSig] = if method.generic_param_count() == 2 {
                &[TypeSig::INT32, TypeSig::STRING]
            } else {
                &int
            };
            let token = module
                .import_well_known_method_generic(method, &[], method_args)
                .unwrap();
            assert_eq!(token.well_known_method(), Some(method));
        }
        for method in [
            ListTMethod::Sort,
            ListTMethod::SortComparison,
            ListTMethod::Find,
        ] {
            let token = module
                .import_well_known_method_generic(method, &int, &[])
                .unwrap();
            assert_eq!(token.well_known_method(), Some(method.into()));
        }
    }

    #[test]
    fn generic_method_lowers_to_mvar() {
        use crate::dotnet::signature::{MemberRefSig, TypeSig};
        let m = AppendInterpolatedStringHandlerMethod::AppendFormattedT;
        // Static metadata: one method type parameter; the parameter is `!!0`.
        let wk: WellKnownMethod = m.into();
        assert_eq!(wk.generic_param_count(), 1);
        // Imported signature carries the arity and an `MVar(0)` parameter.
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let MemberToken::MemberRef(r) = module.import_well_known_method(m).unwrap() else {
            panic!("member ref");
        };
        let MemberRefSig::Method(sig) = r.get().signature.clone() else {
            panic!("method sig");
        };
        assert_eq!(sig.generic_param_count, 1);
        assert_eq!(sig.params, vec![TypeSig::MVar(0)]);
    }

    #[test]
    fn generic_type_lowers_to_var_and_generic_inst() {
        use crate::dotnet::entries::TypeDefOrRef;
        use crate::dotnet::signature::{MemberRefSig, TypeSig};
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));

        // IEnumerator<T>.get_Current() -> T  (the type's generic param, `!0`).
        let cur = IEnumeratorTMethod::GetCurrent;
        let MemberToken::MemberRef(r) = module.import_well_known_method(cur).unwrap() else {
            panic!("member ref");
        };
        let MemberRefSig::Method(sig) = r.get().signature.clone() else {
            panic!("method sig");
        };
        assert_eq!(sig.ret, TypeSig::Var(0));

        // IEnumerable<T>.GetEnumerator() -> IEnumerator<T>  (a generic instantiation).
        let get_enum = IEnumerableTMethod::GetEnumerator;
        let MemberToken::MemberRef(r) = module.import_well_known_method(get_enum).unwrap() else {
            panic!("member ref");
        };
        let MemberRefSig::Method(sig) = r.get().signature.clone() else {
            panic!("method sig");
        };
        match sig.ret {
            TypeSig::GenericInst { generic, args } => {
                match generic.as_ref() {
                    TypeSig::Class(TypeDefOrRef::TypeRef(t)) => {
                        assert_eq!(t.get().name, "IEnumerator`1")
                    }
                    other => panic!("open type: {other:?}"),
                }
                assert_eq!(args, vec![TypeSig::Var(0)]);
            }
            other => panic!("generic inst: {other:?}"),
        }
    }

    #[test]
    fn instantiated_generic_call_recognizes() {
        use crate::dotnet::entries::{Entry, TypeDefOrRef, TypeSpec};
        use crate::dotnet::signature::{MethodSig, TypeSig};

        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        // IEnumerable<int> as a TypeSpec: a GenericInst over the open IEnumerable`1.
        let open = module
            .corlib_type(SystemCollectionsGenericType::IEnumerable_1)
            .unwrap();
        let spec = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
            signature: TypeSig::generic_class(open, vec![TypeSig::INT32]),
            custom_attributes: Vec::new(),
        }));
        // A call to GetEnumerator on the *instantiated* type (TypeSpec parent)
        // recognizes, resolved through the TypeSpec's open generic type.
        let token = module
            .import_method_on(
                &spec,
                "GetEnumerator",
                MethodSig::new_instance(TypeSig::OBJECT, vec![]),
            )
            .unwrap();
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::IEnumerableT(
                IEnumerableTMethod::GetEnumerator
            ))
        );
    }

    #[test]
    fn import_generic_instantiates_declaring_type() {
        // IEnumerator<int>.get_Current imported in its emittable form: the member's
        // parent is a TypeSpec for IEnumerator`1<int>, and it still recognizes.
        use crate::dotnet::entries::MemberRefParent;
        use crate::dotnet::signature::TypeSig;

        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let token = module
            .import_well_known_method_generic(
                IEnumeratorTMethod::GetCurrent,
                &[TypeSig::INT32],
                &[],
            )
            .unwrap();
        let MemberToken::MemberRef(r) = token.clone() else {
            panic!("member ref");
        };
        match &r.get().parent {
            MemberRefParent::TypeSpec(spec) => match &spec.get().signature {
                TypeSig::GenericInst { args, .. } => assert_eq!(args, &vec![TypeSig::INT32]),
                other => panic!("generic inst: {other:?}"),
            },
            other => panic!("typespec parent: {other:?}"),
        }
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::IEnumeratorT(
                IEnumeratorTMethod::GetCurrent
            ))
        );
    }

    #[test]
    fn import_generic_instantiates_method() {
        // AppendFormatted<int> imported in its emittable form: a MethodSpec with
        // instantiation [i32]. Recognition picks the overload by its parameter
        // types: the generic one, not the `object` one of the same name.
        use crate::dotnet::signature::TypeSig;

        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let token = module
            .import_well_known_method_generic(
                AppendInterpolatedStringHandlerMethod::AppendFormattedT,
                &[],
                &[TypeSig::INT32],
            )
            .unwrap();
        let MemberToken::MethodSpec(ms) = token.clone() else {
            panic!("method spec");
        };
        assert_eq!(ms.get().instantiation, vec![TypeSig::INT32]);
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::AppendInterpolatedStringHandler(
                AppendInterpolatedStringHandlerMethod::AppendFormattedT
            ))
        );
    }

    #[test]
    fn primitive_types_in_signatures_encode_as_primitives() {
        use crate::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        // `ArgIterator.GetNextArg` returns a `typedref` (ELEMENT_TYPE_TYPEDBYREF),
        // not a `valuetype System.TypedReference`.
        let token = module
            .import_well_known_method(ArgIteratorMethod::GetNextArg)
            .unwrap();
        let sig = token.method_sig().unwrap();
        assert_eq!(sig.ret, TypeSig::Primitive(PrimitiveType::TypedByRef));
        // A real `GetNextArg` reference (typedref return) recognizes as it.
        let arg_iterator = module.corlib_type(SystemType::ArgIterator).unwrap();
        let real = module
            .import_method_on(
                &arg_iterator,
                "GetNextArg",
                MethodSig::new_instance(TypeSig::Primitive(PrimitiveType::TypedByRef), vec![]),
            )
            .unwrap();
        assert_eq!(
            real.well_known_method(),
            Some(ArgIteratorMethod::GetNextArg.into())
        );
    }

    #[test]
    fn generic_type_methods_recognize() {
        // The imported generic-interface methods recognize back (by name, through
        // the open-generic TypeRef → corlib scope chain).
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for m in [
            WellKnownMethod::IEnumerableT(IEnumerableTMethod::GetEnumerator),
            WellKnownMethod::IEnumeratorT(IEnumeratorTMethod::GetCurrent),
        ] {
            let token = module.import_well_known_method(m).unwrap();
            assert_eq!(token.well_known_method(), Some(m));
        }
    }

    #[test]
    fn nested_type_ctor_and_formatted_import() {
        // The ctor (with a StringBuilder-typed parameter, itself a well-known
        // type) and AppendFormatted import without error.
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for m in [
            AppendInterpolatedStringHandlerMethod::New,
            AppendInterpolatedStringHandlerMethod::AppendFormatted,
        ] {
            let token = module
                .import_well_known_method(m)
                .expect("nested well-known method imports");
            assert!(matches!(token, MemberToken::MemberRef(_)));
        }
    }

    #[test]
    fn flat_interpolated_string_handler_imports_and_recognizes() {
        use DefaultInterpolatedStringHandlerMethod as M;
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        // Every overload — including the generic `AppendFormatted<T>` — imports as
        // a reference on the flat (top-level) handler value type.
        for m in [
            M::New,
            M::AppendLiteral,
            M::AppendFormatted,
            M::AppendFormattedT,
            M::ToStringAndClear,
        ] {
            let token = module
                .import_well_known_method(m)
                .expect("flat well-known method imports");
            assert!(matches!(token, MemberToken::MemberRef(_)));
        }
        // The unambiguously-named methods round-trip through `well_known_method()`.
        for m in [M::New, M::AppendLiteral, M::ToStringAndClear] {
            let token = module.import_well_known_method(m).unwrap();
            assert_eq!(
                token.well_known_method(),
                Some(WellKnownMethod::DefaultInterpolatedStringHandler(m))
            );
        }
        // `AppendFormatted(object, int alignment, string format)` is the real
        // non-generic overload: its token recognizes back as it.
        let formatted = module.import_well_known_method(M::AppendFormatted).unwrap();
        assert_eq!(formatted.method_sig().map(|sig| sig.params.len()), Some(3));
        assert_eq!(
            formatted.well_known_method(),
            Some(WellKnownMethod::DefaultInterpolatedStringHandler(
                M::AppendFormatted
            ))
        );
        // The `AppendFormatted` overloads share a name; the parameter types pick
        // the generic one.
        let formatted_t = module
            .import_well_known_method(M::AppendFormattedT)
            .unwrap();
        assert_eq!(
            formatted_t.well_known_method(),
            Some(WellKnownMethod::DefaultInterpolatedStringHandler(
                M::AppendFormattedT
            ))
        );
    }
}
