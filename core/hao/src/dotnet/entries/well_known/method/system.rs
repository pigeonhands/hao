//! The core `System` types: `Console`, `Object`, `Type`, `String`, `Enum`, `Array`,
//! `ArgIterator`, `Environment`, `AppDomain`, `IDisposable` and `Debugger`.

use super::super::{SystemDiagnosticsType, SystemReflectionType, SystemType};
use super::WellKnownMethod;
use crate::MethodRegistry;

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
    #[sig(instance "GetField" (string, { SystemReflectionType::BindingFlags }) -> { SystemReflectionType::FieldInfo })]
    GetFieldBF,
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
    #[sig(instance "get_IsByRef" () -> bool)]
    GetIsByRef,
    #[sig(instance "get_IsPointer" () -> bool)]
    GetIsPointer,
    #[sig(instance "get_IsPrimitive" () -> bool)]
    GetIsPrimitive,
    #[sig(instance "get_IsLayoutSequential" () -> bool)]
    GetIsLayoutSequential,
    #[sig(instance "get_IsExplicitLayout" () -> bool)]
    GetIsExplicitLayout,
    /// .NET 8 and later: whether the type is a function pointer (`delegate*`).
    #[sig(virtual "get_IsFunctionPointer" () -> bool)]
    GetIsFunctionPointer,
    #[sig(virtual "GetEnumUnderlyingType" () -> { SystemType::Type })]
    GetEnumUnderlyingType,
    #[sig(virtual "GetFields" ({ SystemReflectionType::BindingFlags }) -> [{ SystemReflectionType::FieldInfo }])]
    GetFieldsBF,
    /// Whether the type is a `ref struct`.
    #[sig(virtual "get_IsByRefLike" () -> bool)]
    GetIsByRefLike,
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
    /// `Environment.FailFast(string)`: an immediate, uncatchable crash with an
    /// optional message.
    #[sig(static "FailFast" (string) -> void)]
    FailFast,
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
#[registry(on = SystemDiagnosticsType::Debugger, member_of = WellKnownMethod::Debugger)]
pub enum DebuggerMethod {
    #[sig(static "get_IsAttached" () -> bool)]
    GetIsAttached,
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
#[registry(on = SystemType::IDisposable, member_of = WellKnownMethod::IDisposable)]
pub enum IDisposableMethod {
    // `IDisposable.Dispose` is an interface method, so `virtual` → `callvirt`.
    #[sig(virtual "Dispose" () -> void)]
    Dispose,
}
