//! `System.Reflection`, `System.Reflection.Emit`, `System.Diagnostics` and
//! `System.ComponentModel`.

use super::super::WellKnownNamespace;
use crate::TypeRegistry;

/// Well-known types in the `System.Reflection` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemReflection, module = SystemRuntime)]
pub enum SystemReflectionType {
    PropertyInfo,
    EventInfo,
    ParameterInfo,
    Module,
    AssemblyName,
    TypeInfo,
    CustomAttributeData,
    Pointer,
    #[registry(value_type)]
    BindingFlags,
    #[registry(value_type)]
    MethodAttributes,
    #[registry(value_type)]
    FieldAttributes,
    #[registry(value_type)]
    TypeAttributes,
    #[registry(value_type)]
    PropertyAttributes,
    #[registry(value_type)]
    ParameterAttributes,
    #[registry(value_type)]
    MethodImplAttributes,
    #[registry(value_type)]
    CallingConventions,
    MethodInfo,
    ConstructorInfo,
    MethodBase,
    FieldInfo,
    MemberInfo,
    Missing,
    AssemblyKeyFileAttribute,
    AssemblyKeyNameAttribute,
    DefaultMemberAttribute,
    Assembly,
    Binder,
}

/// Well-known types in the `System.Diagnostics` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemDiagnostics, module = SystemRuntime)]
pub enum SystemDiagnosticsType {
    Stopwatch,
    Debug,
    #[registry(module = SystemDiagnosticsTraceSource)]
    Trace,
    ConditionalAttribute,
    #[registry(module = SystemDiagnosticsStackTrace)]
    StackTrace,
    #[registry(module = SystemDiagnosticsStackTrace)]
    StackFrame,
    #[registry(module = SystemDiagnosticsProcess)]
    Process,
    #[registry(module = SystemDiagnosticsProcess)]
    ProcessStartInfo,
    DebuggerTypeProxyAttribute,
    Debugger,
    DebuggerDisplayAttribute,
    DebuggerNonUserCodeAttribute,
    DebuggerHiddenAttribute,
    DebuggerBrowsableAttribute,
    DebuggerStepThroughAttribute,
    #[registry(value_type)]
    DebuggerBrowsableState,
    DebuggableAttribute,
}

/// Well-known types in the `System.ComponentModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemComponentModel, module = SystemComponentModelPrimitives)]
pub enum SystemComponentModelType {
    DesignerSerializationVisibilityAttribute,
    #[registry(module = SystemObjectModel)]
    INotifyPropertyChanged,
    #[registry(module = SystemRuntime)]
    EditorBrowsableAttribute,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    EditorBrowsableState,
}

/// Well-known types in the `System.Reflection.Emit` namespace: building
/// methods at run time.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemReflectionEmit, module = SystemReflectionEmitLightweight)]
pub enum SystemReflectionEmitType {
    DynamicMethod,
    DynamicILInfo,
    #[registry(module = SystemReflectionEmitIlGeneration)]
    ILGenerator,
}
