//! Building and running methods at run time with `System.Reflection.Emit`
//! (`DynamicMethod`, and `DynamicILInfo` for supplying raw IL), and the
//! runtime types such code meets: `[ThreadStatic]` and the exception a failed
//! type initializer throws. Folded into [`WellKnownMethod`] like the other
//! groups.

use super::super::{
    SystemGlobalizationType, SystemReflectionEmitType, SystemReflectionType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

/// `System.Reflection.Emit.DynamicMethod`: a method created at run time,
/// whose body comes from an `ILGenerator` or a `DynamicILInfo`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionEmitType::DynamicMethod, member_of = WellKnownMethod::DynamicMethod)]
pub enum DynamicMethodMethod {
    /// `(string name, Type returnType, Type[] parameterTypes)`.
    #[sig(ctor ".ctor" (string, { SystemType::Type }, [{ SystemType::Type }]) -> void)]
    New,
    /// `(string name, Type returnType, Type[] parameterTypes, bool restrictedSkipVisibility)`.
    #[sig(ctor ".ctor" (string, { SystemType::Type }, [{ SystemType::Type }], bool) -> void)]
    NewRestrictedSkipVisibility,
    /// `(string name, Type returnType, Type[] parameterTypes, Type owner, bool skipVisibility)`.
    #[sig(ctor ".ctor" (string, { SystemType::Type }, [{ SystemType::Type }], { SystemType::Type }, bool) -> void)]
    NewOwnerType,
    /// `(string name, Type returnType, Type[] parameterTypes, Module m, bool skipVisibility)`.
    #[sig(ctor ".ctor" (string, { SystemType::Type }, [{ SystemType::Type }], { SystemReflectionType::Module }, bool) -> void)]
    NewOwnerModule,
    #[sig(instance "GetILGenerator" () -> { SystemReflectionEmitType::ILGenerator })]
    GetILGenerator,
    #[sig(instance "GetDynamicILInfo" () -> { SystemReflectionEmitType::DynamicILInfo })]
    GetDynamicILInfo,
    #[sig(virtual "CreateDelegate" ({ SystemType::Type }) -> { SystemType::Delegate })]
    CreateDelegate,
    #[sig(virtual "CreateDelegate" ({ SystemType::Type }, object) -> { SystemType::Delegate })]
    CreateDelegateTarget,
    /// `Invoke(object obj, BindingFlags invokeAttr, Binder binder, object[] parameters, CultureInfo culture)`.
    #[sig(virtual "Invoke" (object, { SystemReflectionType::BindingFlags }, { SystemReflectionType::Binder }, [object], { SystemGlobalizationType::CultureInfo }) -> object)]
    Invoke,
}

/// `System.Reflection.Emit.DynamicILInfo`: a `DynamicMethod`'s body given as
/// raw IL bytes, local signature and exception clauses, with tokens issued
/// by [`GetTokenFor`](DynamicILInfoMethod::GetTokenForMethodHandle).
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemReflectionEmitType::DynamicILInfo, member_of = WellKnownMethod::DynamicILInfo)]
pub enum DynamicILInfoMethod {
    /// `SetCode(byte[] code, int maxStackSize)`.
    #[sig(instance "SetCode" ([u8], i32) -> void)]
    SetCode,
    #[sig(instance "SetLocalSignature" ([u8]) -> void)]
    SetLocalSignature,
    #[sig(instance "SetExceptions" ([u8]) -> void)]
    SetExceptions,
    #[sig(instance "get_DynamicMethod" () -> { SystemReflectionEmitType::DynamicMethod })]
    GetDynamicMethod,
    /// A token for a signature blob (a `calli` site's).
    #[sig(instance "GetTokenFor" ([u8]) -> i32)]
    GetTokenForSignature,
    #[sig(instance "GetTokenFor" ({ SystemReflectionEmitType::DynamicMethod }) -> i32)]
    GetTokenForDynamicMethod,
    #[sig(instance "GetTokenFor" ({ SystemType::RuntimeFieldHandle }) -> i32)]
    GetTokenForFieldHandle,
    /// A field of a generic type, in the instantiation the type handle names.
    #[sig(instance "GetTokenFor" ({ SystemType::RuntimeFieldHandle }, { SystemType::RuntimeTypeHandle }) -> i32)]
    GetTokenForFieldHandleInType,
    #[sig(instance "GetTokenFor" ({ SystemType::RuntimeMethodHandle }) -> i32)]
    GetTokenForMethodHandle,
    /// A method of a generic type, in the instantiation the type handle names.
    #[sig(instance "GetTokenFor" ({ SystemType::RuntimeMethodHandle }, { SystemType::RuntimeTypeHandle }) -> i32)]
    GetTokenForMethodHandleInType,
    #[sig(instance "GetTokenFor" ({ SystemType::RuntimeTypeHandle }) -> i32)]
    GetTokenForTypeHandle,
    /// A token for a string literal, for `ldstr`.
    #[sig(instance "GetTokenFor" (string) -> i32)]
    GetTokenForString,
}

/// `System.TypeInitializationException`: what a type's static constructor
/// throwing turns into.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::TypeInitializationException, member_of = WellKnownMethod::TypeInitializationException)]
pub enum TypeInitializationExceptionMethod {
    /// `(string fullTypeName, Exception innerException)`.
    #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
    New,
    #[sig(instance "get_TypeName" () -> string)]
    GetTypeName,
}

/// `System.ThreadStaticAttribute`: marks a static field as one per thread.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::ThreadStaticAttribute, member_of = WellKnownMethod::ThreadStaticAttribute)]
pub enum ThreadStaticAttributeMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
}
