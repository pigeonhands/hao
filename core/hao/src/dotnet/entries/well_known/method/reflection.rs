//! `System.Reflection`: `Assembly`, `AssemblyName`, `MemberInfo`, `MethodBase`,
//! `ConstructorInfo`, `FieldInfo`, `ParameterInfo` and `RuntimeMethodHandle`.

use super::super::{SystemGlobalizationType, SystemIoType, SystemReflectionType, SystemType};
use super::WellKnownMethod;
use crate::MethodRegistry;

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
    /// with [`BindingFlags::DO_NOT_WRAP_EXCEPTIONS`](super::super::BindingFlags::DO_NOT_WRAP_EXCEPTIONS),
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
