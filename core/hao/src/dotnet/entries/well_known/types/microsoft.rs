//! Language and desktop-framework support libraries: `Microsoft.CSharp`'s
//! runtime binder, `Microsoft.VisualBasic.*` and `System.Windows.Forms`.

use super::super::WellKnownNamespace;
use crate::TypeRegistry;

/// Well-known types in the `Microsoft.CSharp.RuntimeBinder` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::MicrosoftCSharpRuntimeBinder, module = MicrosoftCSharp)]
pub enum MicrosoftCSharpRuntimeBinderType {
    Binder,
    CSharpArgumentInfo,
    #[registry(value_type)]
    CSharpArgumentInfoFlags,
    #[registry(value_type)]
    CSharpBinderFlags,
}

/// Well-known types in the `Microsoft.VisualBasic` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::MicrosoftVisualBasic, module = MicrosoftVisualBasic)]
pub enum MicrosoftVisualBasicType {
    #[registry(value_type)]
    CallType,
    Embedded,
    #[registry(value_type)]
    CompareMethod,
    Strings,
    ErrObject,
    FileSystem,
    Information,
    Interaction,
    Conversion,
}

/// Well-known types in the `Microsoft.VisualBasic.CompilerServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::MicrosoftVisualBasicCompilerServices, module = MicrosoftVisualBasic)]
pub enum MicrosoftVisualBasicCompilerServicesType {
    Conversions,
    Operators,
    NewLateBinding,
    EmbeddedOperators,
    StandardModuleAttribute,
    Utils,
    LikeOperator,
    ProjectData,
    ObjectFlowControl,
    StaticLocalInitFlag,
    StringType,
    IncompleteInitialization,
    Versioned,
}

/// Well-known types in the `Microsoft.VisualBasic.ApplicationServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::MicrosoftVisualBasicApplicationServices, module = MicrosoftVisualBasic)]
pub enum MicrosoftVisualBasicApplicationServicesType {
    ApplicationBase,
    WindowsFormsApplicationBase,
}

/// Well-known types in the `System.Windows.Forms` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemWindowsForms, module = SystemWindowsForms)]
pub enum SystemWindowsFormsType {
    Form,
    Application,
}
