//! The well-known namespaces: one variant per .NET namespace, naming the type
//! registry (in `types.rs`) that lists its types and any registries of types
//! nested in them. `#[derive(NamespaceRegistry)]` generates the [`WellKnown`]
//! aggregate from it, one variant per listed registry, and the mapping between
//! the two both ways.

use super::*;
use crate::dotnet::entries::TypeDefOrRef;
use crate::NamespaceRegistry;

/// The well-known type `ty` names. A type reference must come from a BCL
/// assembly (corlib or a well-known one), so a same-named type of another
/// library isn't mistaken for it; a constructed generic (`IEnumerable<int>`)
/// names its open type.
fn bcl_type(ty: &TypeDefOrRef) -> Option<WellKnown> {
    match ty {
        TypeDefOrRef::TypeRef(r) => r.get().well_known(),
        TypeDefOrRef::TypeDef(d) => {
            let d = d.get();
            WellKnown::from_full_name(&d.namespace, &d.name)
        }
        TypeDefOrRef::TypeSpec(s) => bcl_type(s.get().signature.type_def_or_ref()?),
    }
}

/// A .NET namespace with well-known types. [`WellKnown::namespace`] and
/// [`WellKnownMethod::namespace`] give the one a type or method is declared in.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, NamespaceRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(types = WellKnown, from_type = bcl_type)]
#[aggregate(doc = " A well-known .NET type, grouped by namespace. `full_name`, `type_name` and")]
#[aggregate(doc = " the registries' `name` strip the generic arity suffix (``Nullable`1`` ->")]
#[aggregate(doc = " `Nullable`); `from_full_name` expects it.")]
#[aggregate(derive(Debug, Copy, Clone, PartialEq, Eq, Hash))]
#[aggregate(cfg_attr(feature = "reflect", derive(facet::Facet), repr(C)))]
pub enum WellKnownNamespace {
    /// `System`.
    #[registry(name = "System", types = SystemType)]
    System,
    /// `System.Runtime.CompilerServices`.
    #[registry(name = "System.Runtime.CompilerServices", types = SystemRuntimeCompilerServicesType, nested(AwaitableNested(AwaitableNestedType)))]
    SystemRuntimeCompilerServices,
    /// `System.Collections.Generic`.
    #[registry(name = "System.Collections.Generic", types = SystemCollectionsGenericType, nested(ListNested(ListNestedType)))]
    SystemCollectionsGeneric,
    /// `System.Collections`.
    #[registry(name = "System.Collections", types = SystemCollectionsType)]
    SystemCollections,
    /// `System.Collections.ObjectModel`.
    #[registry(name = "System.Collections.ObjectModel", types = SystemCollectionsObjectModelType)]
    SystemCollectionsObjectModel,
    /// `System.Collections.Specialized`.
    #[registry(name = "System.Collections.Specialized", types = SystemCollectionsSpecializedType)]
    SystemCollectionsSpecialized,
    /// `System.Reflection`.
    #[registry(name = "System.Reflection", types = SystemReflectionType)]
    SystemReflection,
    /// `System.Reflection.Emit`.
    #[registry(name = "System.Reflection.Emit", types = SystemReflectionEmitType)]
    SystemReflectionEmit,
    /// `System.Diagnostics`.
    #[registry(name = "System.Diagnostics", types = SystemDiagnosticsType)]
    SystemDiagnostics,
    /// `System.Security.Cryptography`.
    #[registry(name = "System.Security.Cryptography", types = SystemSecurityCryptographyType)]
    SystemSecurityCryptography,
    /// `System.Runtime.ExceptionServices`.
    #[registry(name = "System.Runtime.ExceptionServices", types = SystemRuntimeExceptionServicesType)]
    SystemRuntimeExceptionServices,
    /// `System.Runtime.InteropServices`.
    #[registry(name = "System.Runtime.InteropServices", types = SystemRuntimeInteropServicesType)]
    SystemRuntimeInteropServices,
    /// `System.Threading.Tasks`.
    #[registry(name = "System.Threading.Tasks", types = SystemThreadingTasksType)]
    SystemThreadingTasks,
    /// `System.Threading`.
    #[registry(name = "System.Threading", types = SystemThreadingType)]
    SystemThreading,
    /// `Microsoft.CSharp.RuntimeBinder`.
    #[registry(name = "Microsoft.CSharp.RuntimeBinder", types = MicrosoftCSharpRuntimeBinderType)]
    MicrosoftCSharpRuntimeBinder,
    /// `Microsoft.VisualBasic`.
    #[registry(name = "Microsoft.VisualBasic", types = MicrosoftVisualBasicType)]
    MicrosoftVisualBasic,
    /// `Microsoft.VisualBasic.CompilerServices`.
    #[registry(name = "Microsoft.VisualBasic.CompilerServices", types = MicrosoftVisualBasicCompilerServicesType)]
    MicrosoftVisualBasicCompilerServices,
    /// `Microsoft.VisualBasic.ApplicationServices`.
    #[registry(name = "Microsoft.VisualBasic.ApplicationServices", types = MicrosoftVisualBasicApplicationServicesType)]
    MicrosoftVisualBasicApplicationServices,
    /// `System.Runtime.InteropServices.WindowsRuntime`.
    #[registry(name = "System.Runtime.InteropServices.WindowsRuntime", types = SystemRuntimeInteropServicesWindowsRuntimeType)]
    SystemRuntimeInteropServicesWindowsRuntime,
    /// `Windows.Foundation`.
    #[registry(name = "Windows.Foundation", types = WindowsFoundationType)]
    WindowsFoundation,
    /// `System.ComponentModel`.
    #[registry(name = "System.ComponentModel", types = SystemComponentModelType)]
    SystemComponentModel,
    /// `System.Linq`.
    #[registry(name = "System.Linq", types = SystemLinqType)]
    SystemLinq,
    /// `System.Linq.Expressions`.
    #[registry(name = "System.Linq.Expressions", types = SystemLinqExpressionsType)]
    SystemLinqExpressions,
    /// `System.Xml.Linq`.
    #[registry(name = "System.Xml.Linq", types = SystemXmlLinqType)]
    SystemXmlLinq,
    /// `System.Security`.
    #[registry(name = "System.Security", types = SystemSecurityType)]
    SystemSecurity,
    /// `System.Security.Permissions`.
    #[registry(name = "System.Security.Permissions", types = SystemSecurityPermissionsType)]
    SystemSecurityPermissions,
    /// `System.Windows.Forms`.
    #[registry(name = "System.Windows.Forms", types = SystemWindowsFormsType)]
    SystemWindowsForms,
    /// `System.Runtime`.
    #[registry(name = "System.Runtime", types = SystemRuntimeType)]
    SystemRuntime,
    /// `System.Numerics`.
    #[registry(name = "System.Numerics", types = SystemNumericsType)]
    SystemNumerics,
    /// `System.Text`.
    #[registry(name = "System.Text", types = SystemTextType, nested(StringBuilderNested(StringBuilderNestedType)))]
    SystemText,
    /// `System.Threading.Tasks.Sources`.
    #[registry(name = "System.Threading.Tasks.Sources", types = SystemThreadingTasksSourcesType)]
    SystemThreadingTasksSources,
    /// `System.IO`.
    #[registry(name = "System.IO", types = SystemIoType)]
    SystemIo,
    /// `System.IO.Compression`.
    #[registry(name = "System.IO.Compression", types = SystemIoCompressionType)]
    SystemIoCompression,
    /// `System.Globalization`.
    #[registry(name = "System.Globalization", types = SystemGlobalizationType)]
    SystemGlobalization,
}
