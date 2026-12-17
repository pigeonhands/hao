//! The well-known type namespace table: one row per .NET namespace mapping it to
//! the sub-enum (in `types.rs`) that lists its types. `well_known_namespaces!`
//! (in `macros.rs`) expands this into the central [`WellKnown`](super::WellKnown)
//! aggregate and its cross-namespace dispatch; each sub-enum carries its own
//! namespace, assembly and naming via `#[derive(TypeRegistry)]`.

use super::*;

well_known_namespaces! {
    // "<namespace>" => Variant(SubEnum) [nested { Enclosing => NVariant(NSub), .. }]
    "System" => System(SystemType),
    "System.Runtime.CompilerServices" => SystemRuntimeCompilerServices(SystemRuntimeCompilerServicesType),
    "System.Collections.Generic" => SystemCollectionsGeneric(SystemCollectionsGenericType) nested {
        List_1 => ListNested(ListNestedType),
    },
    "System.Collections" => SystemCollections(SystemCollectionsType),
    "System.Collections.ObjectModel" => SystemCollectionsObjectModel(SystemCollectionsObjectModelType),
    "System.Collections.Specialized" => SystemCollectionsSpecialized(SystemCollectionsSpecializedType),
    "System.Reflection" => SystemReflection(SystemReflectionType),
    "System.Diagnostics" => SystemDiagnostics(SystemDiagnosticsType),
    "System.Security.Cryptography" => SystemSecurityCryptography(SystemSecurityCryptographyType),
    "System.Runtime.ExceptionServices" => SystemRuntimeExceptionServices(SystemRuntimeExceptionServicesType),
    "System.Runtime.InteropServices" => SystemRuntimeInteropServices(SystemRuntimeInteropServicesType),
    "System.Threading.Tasks" => SystemThreadingTasks(SystemThreadingTasksType),
    "System.Threading" => SystemThreading(SystemThreadingType),
    "Microsoft.CSharp.RuntimeBinder" => MicrosoftCSharpRuntimeBinder(MicrosoftCSharpRuntimeBinderType),
    "Microsoft.VisualBasic" => MicrosoftVisualBasic(MicrosoftVisualBasicType),
    "Microsoft.VisualBasic.CompilerServices" => MicrosoftVisualBasicCompilerServices(MicrosoftVisualBasicCompilerServicesType),
    "Microsoft.VisualBasic.ApplicationServices" => MicrosoftVisualBasicApplicationServices(MicrosoftVisualBasicApplicationServicesType),
    "System.Runtime.InteropServices.WindowsRuntime" => SystemRuntimeInteropServicesWindowsRuntime(SystemRuntimeInteropServicesWindowsRuntimeType),
    "Windows.Foundation" => WindowsFoundation(WindowsFoundationType),
    "System.ComponentModel" => SystemComponentModel(SystemComponentModelType),
    "System.Linq" => SystemLinq(SystemLinqType),
    "System.Linq.Expressions" => SystemLinqExpressions(SystemLinqExpressionsType),
    "System.Xml.Linq" => SystemXmlLinq(SystemXmlLinqType),
    "System.Security" => SystemSecurity(SystemSecurityType),
    "System.Security.Permissions" => SystemSecurityPermissions(SystemSecurityPermissionsType),
    "System.Windows.Forms" => SystemWindowsForms(SystemWindowsFormsType),
    "System.Runtime" => SystemRuntime(SystemRuntimeType),
    "System.Numerics" => SystemNumerics(SystemNumericsType),
    "System.Text" => SystemText(SystemTextType) nested {
        // <enclosing type variant> => <new WellKnown variant>(<nested sub-enum>)
        StringBuilder => StringBuilderNested(StringBuilderNestedType),
    },
    "System.Threading.Tasks.Sources" => SystemThreadingTasksSources(SystemThreadingTasksSourcesType),
    "System.IO" => SystemIo(SystemIoType),
    "System.IO.Compression" => SystemIoCompression(SystemIoCompressionType),
    "System.Globalization" => SystemGlobalization(SystemGlobalizationType),
}
