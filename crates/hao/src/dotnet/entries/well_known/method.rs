//! A small vocabulary of common BCL methods that carry their signature, so a
//! caller imports e.g. `Console.WriteLine(string)` in one line without writing
//! the [`MethodSig`](crate::dotnet::signature::MethodSig) by hand.
//!
//! Mirrors [`WellKnown`](super::WellKnown): a top-level
//! [`WellKnownMethod`] keyed by declaring type, each wrapping a per-type method
//! sub-enum, all static metadata. Import a member into a module with
//! [`Module::import_well_known_method`](crate::Module::import_well_known_method).
//!
//! The whole vocabulary is declared by the [`well_known_methods!`] table below
//! (see the macro for the full syntax): a group per declaring type,
//! `Group(SubEnum) = <WellKnown> => { .. }`, and in it
//! a line per method, `Variant = Static|Instance "<.NET name>" (params) -> ret`,
//! where a type is a primitive (`void`, `bool`, `char`, `i8`/`i16`/`i32`/`i64`,
//! `u8`/`u16`/`u32`/`u64`, `f32`, `f64`, `nint`), `string`, `object`, a class
//! type `{ <WellKnown> }`, a value type `(valuetype { <WellKnown> })` or an
//! array `[..]`.

use super::{
    StringBuilderNestedType, SystemCollectionsGenericType, SystemCollectionsType,
    SystemDiagnosticsType, SystemIoType, SystemReflectionType, SystemRuntimeCompilerServicesType,
    SystemRuntimeInteropServicesType, SystemSecurityCryptographyType, SystemTextType, SystemType,
    WellKnown,
};
/// A type in a well-known method's signature, as static metadata. Importing
/// the method ([`Module::import_well_known_method`](crate::Module::import_well_known_method))
/// turns class and value types into references in the module.
#[derive(Debug, Copy, Clone, PartialEq)]
pub enum WellKnownSigType {
    /// `void`, as a return type.
    Void,
    /// `bool`.
    Bool,
    /// `char`.
    Char,
    /// `sbyte`.
    I1,
    /// `short`.
    I2,
    /// `int`.
    I32,
    /// `long`.
    I64,
    /// `double`.
    F64,
    /// `float`.
    F32,
    /// `byte`.
    U1,
    /// `ushort`.
    U2,
    /// `uint`.
    U4,
    /// `ulong`.
    U8,
    /// `nint` (`IntPtr`).
    NInt,
    /// `string`.
    String,
    /// `object`.
    Object,
    /// A reference type.
    Class(WellKnown),
    /// A value type (struct or enum).
    ValueType(WellKnown),
    /// A single-dimensional, zero-based array.
    Array(&'static WellKnownSigType),
    /// A generic parameter of the declaring method (`!!0`), by index.
    MethodGeneric(u32),
    /// A generic parameter of the declaring type (`!0`), by index.
    TypeGeneric(u32),
    /// A generic instantiation, e.g. `IEnumerator<T>`: the open generic type and
    /// one argument per generic parameter.
    GenericInst {
        /// The open generic type (a [`Class`](Self::Class)/[`ValueType`](Self::ValueType)).
        generic: &'static WellKnownSigType,
        /// The type arguments.
        args: &'static [WellKnownSigType],
    },
}

// The vocabulary. Which assembly a declaring type lives in comes from the
// type (`WellKnown::module`), not from here.
well_known_methods! {
    Console(ConsoleMethod) on SystemType::Console => {
        WriteLine     = Static "WriteLine" ()        -> void;
        WriteLineStr  = Static "WriteLine" (string)  -> void;
        WriteLineObj  = Static "WriteLine" (object)  -> void;
        WriteLineI32  = Static "WriteLine" (i32)     -> void;
        WriteLineBool = Static "WriteLine" (bool)    -> void;
        WriteLineChar = Static "WriteLine" (char)    -> void;
        WriteStr      = Static "Write"     (string)  -> void;
        ReadLine      = Static "ReadLine"  ()        -> string;
    }
    Object(ObjectMethod) on SystemType::Object => {
        Ctor            = Instance ".ctor"           ()               -> void;
        ToString        = Instance "ToString"        ()               -> string;
        GetHashCode     = Instance "GetHashCode"     ()               -> i32;
        GetType         = Instance "GetType"         ()               -> { SystemType::Type };
        EqualsObj       = Instance "Equals"          (object)         -> bool;
        ReferenceEquals = Static   "ReferenceEquals" (object, object) -> bool;
    }
    Type(TypeMethod) on SystemType::Type => {
        GetFullName       = Instance "get_FullName"     ()       -> string;
        GetName           = Instance "get_Name"         ()       -> string;
        GetMethodStr      = Instance "GetMethod"        (string) -> { SystemReflectionType::MethodInfo };
        GetTypeFromHandle = Static   "GetTypeFromHandle" ((valuetype { SystemType::RuntimeTypeHandle })) -> { SystemType::Type };
        GetElementType    = Instance "GetElementType"   ()       -> { SystemType::Type };
    }
    String(StringMethod) on SystemType::String => {
        Concat2       = Static   "Concat"        (string, string)         -> string;
        Concat3       = Static   "Concat"        (string, string, string) -> string;
        FormatObj     = Static   "Format"        (string, object)         -> string;
        IsNullOrEmpty = Static   "IsNullOrEmpty" (string)                 -> bool;
        EqualsStr     = Instance "Equals"        (string)                 -> bool;
        GetLength     = Instance "get_Length"    ()                       -> i32;
        GetChars      = Instance "get_Chars"     (i32)                    -> char;
        SubstringI32  = Instance "Substring"     (i32)                    -> string;
        SubstringLen  = Instance "Substring"     (i32, i32)               -> string;
        IndexOfStr    = Instance "IndexOf"       (string)                 -> i32;
        StartsWith    = Instance "StartsWith"    (string)                 -> bool;
        EndsWith      = Instance "EndsWith"      (string)                 -> bool;
        Trim          = Instance "Trim"          ()                       -> string;
        ToUpper       = Instance "ToUpper"       ()                       -> string;
        ToLower       = Instance "ToLower"       ()                       -> string;
        ContainsStr   = Instance "Contains"      (string)                 -> bool;
        ReplaceStr    = Instance "Replace"       (string, string)         -> string;
        Intern        = Static   "Intern"        (string)                 -> string;
        ToCharArray      = Instance "ToCharArray" ()                       -> [char];
        ToCharArrayRange = Instance "ToCharArray" (i32, i32)               -> [char];
        NewChars         = Instance ".ctor"       ([char])                 -> void;
        NewCharsRange    = Instance ".ctor"       ([char], i32, i32)       -> void;
        OpEquality    = Static   "op_Equality"   (string, string)         -> bool;
        OpInequality  = Static   "op_Inequality" (string, string)         -> bool;
        ToUpperInv    = Instance "ToUpperInvariant" ()                    -> string;
        ToLowerInv    = Instance "ToLowerInvariant" ()                    -> string;
    }
    Int32(Int32Method) on SystemType::Int32 => {
        ToString = Instance "ToString" () -> string;
    }
    Enum(EnumMethod) on SystemType::Enum => {
        HasFlag = Instance "HasFlag" ({ SystemType::Enum }) -> bool;
    }
    ArrayType(ArrayTypeMethod) on SystemType::Array => {
        CreateInstance = Static "CreateInstance" ({ SystemType::Type }, i32) -> { SystemType::Array };
    }
    Stream(StreamMethod) on SystemIoType::Stream => {
        GetLength = Instance "get_Length" ()            -> i64;
        ReadByte  = Instance "ReadByte"   ()            -> i32;
        Read      = Instance "Read"       ([u8], i32, i32) -> i32;
        Write     = Instance "Write"      ([u8], i32, i32) -> void;
        CopyTo    = Instance "CopyTo"     ({ SystemIoType::Stream }) -> void;
    }
    MemoryStream(MemoryStreamMethod) on SystemIoType::MemoryStream => {
        New                  = Instance ".ctor"   ()           -> void;
        NewBytes             = Instance ".ctor"   ([u8])       -> void;
        NewFromArrayWritable = Instance ".ctor"   ([u8], bool) -> void;
        ToArray              = Instance "ToArray" ()           -> [u8];
    }
    BitConverter(BitConverterMethod) on SystemType::BitConverter => {
        ToInt32     = Static "ToInt32"  ([u8], i32) -> i32;
        ToInt64     = Static "ToInt64"  ([u8], i32) -> i64;
        ToUInt32    = Static "ToUInt32" ([u8], i32) -> u32;
        ToUInt64    = Static "ToUInt64" ([u8], i32) -> u64;
        ToSingle    = Static "ToSingle" ([u8], i32) -> f32;
        ToDouble    = Static "ToDouble" ([u8], i32) -> f64;
        GetBytesI32 = Static "GetBytes" (i32)       -> [u8];
        GetBytesI64 = Static "GetBytes" (i64)       -> [u8];
    }
    StringBuilder(StringBuilderMethod) on SystemTextType::StringBuilder => {
        New           = Instance ".ctor"      ()       -> void;
        NewStr        = Instance ".ctor"      (string) -> void;
        AppendStr     = Instance "Append"     (string) -> { SystemTextType::StringBuilder };
        AppendChar    = Instance "Append"     (char)   -> { SystemTextType::StringBuilder };
        AppendI32     = Instance "Append"     (i32)    -> { SystemTextType::StringBuilder };
        AppendObj     = Instance "Append"     (object) -> { SystemTextType::StringBuilder };
        AppendLineStr = Instance "AppendLine" (string) -> { SystemTextType::StringBuilder };
        InsertStr     = Instance "Insert"     (i32, string) -> { SystemTextType::StringBuilder };
        Clear         = Instance "Clear"      ()       -> { SystemTextType::StringBuilder };
        ToString      = Instance "ToString"   ()       -> string;
    }
    AppendInterpolatedStringHandler(AppendInterpolatedStringHandlerMethod)
        on StringBuilderNestedType::AppendInterpolatedStringHandler => {
        New              = Instance ".ctor" (i32, i32, { SystemTextType::StringBuilder }) -> void;
        AppendLiteral    = Instance "AppendLiteral"   (string)        -> void;
        AppendFormatted  = Instance "AppendFormatted" (object)        -> void;
        // The generic overload C# emits for `sb.Append($"..{x}..")`: AppendFormatted<T>(T).
        AppendFormattedT<T> = Instance "AppendFormatted" ((generic T)) -> void;
    }
    // The flat handler C# lowers a standalone `$"..{x}.."` to: it accumulates its
    // own string (not into a StringBuilder) and ends in `ToStringAndClear`. A
    // top-level value type, so not nested like `AppendInterpolatedStringHandler`.
    DefaultInterpolatedStringHandler(DefaultInterpolatedStringHandlerMethod)
        on SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler => {
        New                 = Instance ".ctor"            (i32, i32)    -> void;
        AppendLiteral       = Instance "AppendLiteral"    (string)      -> void;
        AppendFormatted     = Instance "AppendFormatted"  (object)      -> void;
        AppendFormattedT<T> = Instance "AppendFormatted"  ((generic T)) -> void;
        ToStringAndClear    = Instance "ToStringAndClear" ()            -> string;
    }
    // Generic collection interfaces, demonstrating type generics (`Var`) and a
    // generic instantiation in a return type.
    IEnumerableT(IEnumerableTMethod)<T> on SystemCollectionsGenericType::IEnumerable_1 => {
        GetEnumerator = Instance "GetEnumerator" ()
            -> (inst { SystemCollectionsGenericType::IEnumerator_1 } (typegeneric T));
    }
    IEnumeratorT(IEnumeratorTMethod)<T> on SystemCollectionsGenericType::IEnumerator_1 => {
        GetCurrent = Instance "get_Current" () -> (typegeneric T);
        MoveNext   = Instance "MoveNext"    () -> bool;
    }
    // Generic `List<T>` — a concrete generic collection usable as `new List<T>()`
    // with `Add`/`ToArray` in a body.
    ListT(ListTMethod)<T> on SystemCollectionsGenericType::List_1 => {
        New     = Instance ".ctor"   ()                -> void;
        Add     = Instance "Add"     ((typegeneric T)) -> void;
        ToArray = Instance "ToArray" ()                -> [(typegeneric T)];
    }
    Encoding(EncodingMethod) on SystemTextType::Encoding => {
        GetUtf8       = Static   "get_UTF8"    ()                   -> { SystemTextType::Encoding };
        GetUnicode    = Static   "get_Unicode" ()                   -> { SystemTextType::Encoding };
        GetAscii      = Static   "get_ASCII"   ()                   -> { SystemTextType::Encoding };
        GetString     = Instance "GetString"   ([u8]) -> string;
        GetStringPart = Instance "GetString"   ([u8], i32, i32) -> string;
        GetBytes      = Instance "GetBytes"     (string) -> [u8];
    }
    Math(MathMethod) on SystemType::Math => {
        MaxI32   = Static "Max"      (i32, i32) -> i32;
        MinI32   = Static "Min"      (i32, i32) -> i32;
        AbsI32   = Static "Abs"      (i32)      -> i32;
        SignI32  = Static "Sign"     (i32)      -> i32;
        Floor    = Static "Floor"    (f64)      -> f64;
        Ceiling  = Static "Ceiling"  (f64)      -> f64;
        Round    = Static "Round"    (f64)      -> f64;
        Truncate = Static "Truncate" (f64)      -> f64;
        Sqrt     = Static "Sqrt"     (f64)      -> f64;
        Pow      = Static "Pow"      (f64, f64) -> f64;
    }
    Convert(ConvertMethod) on SystemType::Convert => {
        ToStringObj      = Static "ToString"         (object) -> string;
        ToInt32Str       = Static "ToInt32"          (string) -> i32;
        ToInt64Str       = Static "ToInt64"          (string) -> i64;
        ToBooleanStr     = Static "ToBoolean"        (string) -> bool;
        FromBase64String = Static "FromBase64String" (string) -> [u8];
        ToBase64String   = Static "ToBase64String"   ([u8])   -> string;
    }
    Environment(EnvironmentMethod) on SystemType::Environment => {
        GetNewLine                = Static "get_NewLine"            ()       -> string;
        GetMachineName            = Static "get_MachineName"        ()       -> string;
        GetProcessorCount         = Static "get_ProcessorCount"     ()       -> i32;
        GetEnvironmentVariableStr = Static "GetEnvironmentVariable" (string) -> string;
        Exit                      = Static "Exit"                   (i32)    -> void;
    }
    Gc(GcMethod) on SystemType::GC => {
        Collect              = Static "Collect"              ()    -> void;
        CollectGen           = Static "Collect"              (i32) -> void;
        SuppressFinalize     = Static "SuppressFinalize"     (object) -> void;
        TryStartNoGCRegion   = Static "TryStartNoGCRegion"  (i64) -> bool;
        EndNoGCRegion        = Static "EndNoGCRegion"        ()    -> void;
    }
    Marshal(MarshalMethod) on SystemRuntimeInteropServicesType::Marshal => {
        PtrToStringAuto      = Static "PtrToStringAuto"      (nint)   -> string;
        StringToCoTaskMemUni = Static "StringToCoTaskMemUni" (string) -> nint;
        FreeCoTaskMem        = Static "FreeCoTaskMem"        (nint)   -> void;
        UnsafeAddrOfPinnedArrayElement = Static "UnsafeAddrOfPinnedArrayElement" ({ SystemType::Array }, i32) -> nint;
    }
    Array(ArrayMethod) on SystemType::Array => {
        GetLength = Instance "get_Length" () -> i32;
    }
    Exception(ExceptionMethod) on SystemType::Exception => {
        GetHResult = Instance "get_HResult" () -> i32;
    }
    Assembly(AssemblyMethod) on SystemReflectionType::Assembly => {
        GetExecutingAssembly = Static "GetExecutingAssembly" () -> { SystemReflectionType::Assembly };
        GetLocation          = Instance "get_Location"       () -> string;
        LoadFrom   = Static   "LoadFrom" (string) -> { SystemReflectionType::Assembly };
        GetName    = Instance "GetName"  ()       -> { SystemReflectionType::AssemblyName };
        GetTypeStr = Instance "GetType"  (string) -> { SystemType::Type };
        GetTypes   = Instance "GetTypes" ()       -> [{ SystemType::Type }];
        GetManifestResourceStream = Instance "GetManifestResourceStream" (string) -> { SystemIoType::Stream };
    }
    TypeExt(TypeExtMethod) on SystemType::Type => {
        GetTypeStatic = Static   "GetType"    (string) -> { SystemType::Type };
        GetMethodBF   = Instance "GetMethod"  (string, (valuetype { SystemReflectionType::BindingFlags })) -> { SystemReflectionType::MethodInfo };
        GetMethodsBF  = Instance "GetMethods" ((valuetype { SystemReflectionType::BindingFlags })) -> [{ SystemReflectionType::MethodInfo }];
    }
    MethodBase(MethodBaseMethod) on SystemReflectionType::MethodBase => {
        GetMethodHandle = Instance "get_MethodHandle" () -> (valuetype { SystemType::RuntimeMethodHandle });
        GetParameters   = Instance "GetParameters"    () -> [{ SystemReflectionType::ParameterInfo }];
        GetIsGenericMethodDefinition = Instance "get_IsGenericMethodDefinition" () -> bool;
        GetMethodFromHandle        = Static "GetMethodFromHandle" ((valuetype { SystemType::RuntimeMethodHandle })) -> { SystemReflectionType::MethodBase };
        GetMethodFromHandleGeneric = Static "GetMethodFromHandle" ((valuetype { SystemType::RuntimeMethodHandle }), (valuetype { SystemType::RuntimeTypeHandle })) -> { SystemReflectionType::MethodBase };
    }
    FieldInfo(FieldInfoMethod) on SystemReflectionType::FieldInfo => {
        GetFieldFromHandle        = Static "GetFieldFromHandle" ((valuetype { SystemType::RuntimeFieldHandle })) -> { SystemReflectionType::FieldInfo };
        GetFieldFromHandleGeneric = Static "GetFieldFromHandle" ((valuetype { SystemType::RuntimeFieldHandle }), (valuetype { SystemType::RuntimeTypeHandle })) -> { SystemReflectionType::FieldInfo };
    }
    ParameterInfo(ParameterInfoMethod) on SystemReflectionType::ParameterInfo => {
        GetParameterType = Instance "get_ParameterType" () -> { SystemType::Type };
    }
    RuntimeMethodHandle(RuntimeMethodHandleMethod) on SystemType::RuntimeMethodHandle => {
        GetFunctionPointer = Instance "GetFunctionPointer" () -> nint;
    }
    RuntimeHelpers(RuntimeHelpersMethod) on SystemRuntimeCompilerServicesType::RuntimeHelpers => {
        PrepareMethod   = Static "PrepareMethod"   ((valuetype { SystemType::RuntimeMethodHandle })) -> void;
        InitializeArray = Static "InitializeArray" ({ SystemType::Array }, (valuetype { SystemType::RuntimeFieldHandle })) -> void;
    }
    Buffer(BufferMethod) on SystemType::Buffer => {
        ByteLength = Static "ByteLength" ({ SystemType::Array })           -> i32;
        GetByte    = Static "GetByte"    ({ SystemType::Array }, i32)      -> u8;
        SetByte    = Static "SetByte"    ({ SystemType::Array }, i32, u8)  -> void;
        BlockCopy  = Static "BlockCopy"  ({ SystemType::Array }, i32, { SystemType::Array }, i32, i32) -> void;
    }
    Sha256(Sha256Method) on SystemSecurityCryptographyType::SHA256 => {
        HashData = Static "HashData" ([u8]) -> [u8];
    }
    HashAlgorithmName(HashAlgorithmNameMethod) on SystemSecurityCryptographyType::HashAlgorithmName => {
        GetSha256 = Static "get_SHA256" () -> (valuetype { SystemSecurityCryptographyType::HashAlgorithmName });
    }
    RsaSignaturePadding(RsaSignaturePaddingMethod) on SystemSecurityCryptographyType::RSASignaturePadding => {
        GetPkcs1 = Static "get_Pkcs1" () -> { SystemSecurityCryptographyType::RSASignaturePadding };
    }
    Rsa(RsaMethod) on SystemSecurityCryptographyType::RSA => {
        Create             = Static   "Create"             ()                                       -> { SystemSecurityCryptographyType::RSA };
        FromXmlString      = Instance "FromXmlString"      (string)                                 -> void;
        VerifyHash         = Instance "VerifyHash"         ([u8], [u8], (valuetype { SystemSecurityCryptographyType::HashAlgorithmName }), { SystemSecurityCryptographyType::RSASignaturePadding }) -> bool;
    }
    Debugger(DebuggerMethod) on SystemDiagnosticsType::Debugger => {
        GetIsAttached = Static "get_IsAttached" () -> bool;
    }
    StreamReader(StreamReaderMethod) on SystemIoType::StreamReader => {
        NewStream = Instance ".ctor"     ({ SystemIoType::Stream }) -> void;
        ReadToEnd = Instance "ReadToEnd" ()                                               -> string;
    }
    File(FileMethod) on SystemIoType::File => {
        ReadAllBytes = Static "ReadAllBytes" (string) -> [u8];
        ReadAllText = Static "ReadAllText" (string) -> string;
    }
    AppDomain(AppDomainMethod) on SystemType::AppDomain => {
        GetCurrentDomain = Static   "get_CurrentDomain" () -> { SystemType::AppDomain };
        GetAssemblies    = Instance "GetAssemblies"     () -> [{ SystemReflectionType::Assembly }];
    }
    AssemblyName(AssemblyNameMethod) on SystemReflectionType::AssemblyName => {
        GetName = Instance "get_Name" () -> string;
    }
    MemberInfo(MemberInfoMethod) on SystemReflectionType::MemberInfo => {
        GetName = Instance "get_Name" () -> string;
    }
    StringExt(StringExtMethod) on SystemType::String => {
        OpEquality = Static "op_Equality" (string, string) -> bool;
    }
    ArrayList(ArrayListMethod) on SystemCollectionsType::ArrayList => {
        New     = Instance ".ctor"   ()       -> void;
        Add     = Instance "Add"     (object) -> i32;
        ToArray = Instance "ToArray" ()       -> [object];
    }
    IEnumerable(IEnumerableMethod) on SystemCollectionsType::IEnumerable => {
        GetEnumerator = Instance "GetEnumerator" () -> { SystemCollectionsType::IEnumerator };
    }
    IEnumerator(IEnumeratorMethod) on SystemCollectionsType::IEnumerator => {
        MoveNext   = Instance "MoveNext"    () -> bool;
        GetCurrent = Instance "get_Current" () -> object;
    }
}

impl WellKnownMethod {
    /// The call kind to invoke this method with when none is given explicitly:
    /// a static method → [`Static`](crate::dotnet::il::CallKind::Static); an
    /// instance method → [`Instance`](crate::dotnet::il::CallKind::Instance)
    /// (a plain `call`) when its declaring type is a value type — `callvirt` is
    /// illegal on a value-type receiver — else
    /// [`Virtual`](crate::dotnet::il::CallKind::Virtual) (`callvirt`).
    pub fn default_call_kind(self) -> crate::dotnet::il::CallKind {
        use crate::dotnet::entries::well_known::TypeName;
        use crate::dotnet::il::CallKind;
        if self.is_instance() {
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
            WellKnownMethod::TypeExt(TypeExtMethod::GetMethodBF),
            // Array return.
            WellKnownMethod::AppDomain(AppDomainMethod::GetAssemblies),
            WellKnownMethod::TypeExt(TypeExtMethod::GetMethodsBF),
            WellKnownMethod::MethodBase(MethodBaseMethod::GetParameters),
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
            WellKnownMethod::StringExt(StringExtMethod::OpEquality),
            // Constructor, object param, array-of-object return.
            WellKnownMethod::ArrayList(ArrayListMethod::New),
            WellKnownMethod::ArrayList(ArrayListMethod::Add),
            WellKnownMethod::ArrayList(ArrayListMethod::ToArray),
            // Interface methods with a class-typed return.
            WellKnownMethod::IEnumerable(IEnumerableMethod::GetEnumerator),
            WellKnownMethod::IEnumerator(IEnumeratorMethod::MoveNext),
            WellKnownMethod::IEnumerator(IEnumeratorMethod::GetCurrent),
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
    fn generic_method_lowers_to_mvar() {
        use crate::dotnet::signature::{MemberRefSig, TypeSig};
        let m = AppendInterpolatedStringHandlerMethod::AppendFormattedT;
        // Static metadata: one method type parameter; the parameter is `!!0`.
        let wk: WellKnownMethod = m.into();
        assert_eq!(wk.generic_param_count(), 1);
        assert_eq!(wk.params(), &[WellKnownSigType::MethodGeneric(0)]);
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
        assert_eq!(
            WellKnownMethod::from(cur).ret(),
            WellKnownSigType::TypeGeneric(0)
        );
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
        // instantiation [i32]. Recognition collapses by name to the first
        // "AppendFormatted" overload (the object one), as always.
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
                AppendInterpolatedStringHandlerMethod::AppendFormatted
            ))
        );
    }

    #[test]
    fn generic_type_methods_recognize() {
        // The imported generic-interface methods recognize back (by name, through
        // the open-generic TypeRef → corlib scope chain).
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for m in [
            WellKnownMethod::IEnumerableT(IEnumerableTMethod::GetEnumerator),
            WellKnownMethod::IEnumeratorT(IEnumeratorTMethod::MoveNext),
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
        // Name-only resolution collapses the two `AppendFormatted` overloads onto
        // the first declared one (callers disambiguate by arity) — documents the
        // deliberate contract.
        let formatted_t = module
            .import_well_known_method(M::AppendFormattedT)
            .unwrap();
        assert_eq!(
            formatted_t.well_known_method(),
            Some(WellKnownMethod::DefaultInterpolatedStringHandler(
                M::AppendFormatted
            ))
        );
    }
}
