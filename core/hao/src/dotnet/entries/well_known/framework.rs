//! Where each well-known type lives on .NET Framework 4.x (and Mono). The type
//! registries' `module` names the .NET (Core) reference assembly; Framework
//! splits the BCL differently (`mscorlib`, `System`, `System.Core`, …).

use super::{
    SystemCollectionsGenericType, SystemDiagnosticsType, SystemIoType,
    SystemRuntimeCompilerServicesType, SystemRuntimeInteropServicesType, SystemThreadingType,
    SystemType, WellKnown, WellKnownModule,
};

impl WellKnown {
    /// The .NET Framework assembly the type is referenced from: `mscorlib` for
    /// most of the BCL, `System`/`System.Core`/… for the rest. Types that
    /// .NET Framework doesn't have report `mscorlib`.
    pub fn framework_module(self) -> WellKnownModule {
        use WellKnownModule::{
            MicrosoftCSharp, MicrosoftVisualBasicFramework, Mscorlib, System, SystemCore,
            SystemWindowsForms, SystemXmlLinqFramework,
        };
        match self {
            WellKnown::MicrosoftCSharpRuntimeBinder(_) => MicrosoftCSharp,
            WellKnown::MicrosoftVisualBasic(_)
            | WellKnown::MicrosoftVisualBasicCompilerServices(_)
            | WellKnown::MicrosoftVisualBasicApplicationServices(_) => {
                MicrosoftVisualBasicFramework
            }
            WellKnown::SystemXmlLinq(_) => SystemXmlLinqFramework,
            WellKnown::SystemWindowsForms(_) => SystemWindowsForms,
            WellKnown::SystemLinq(_) | WellKnown::SystemLinqExpressions(_) => SystemCore,
            WellKnown::SystemIoCompression(_)
            | WellKnown::SystemComponentModel(_)
            | WellKnown::SystemCollectionsSpecialized(_) => System,
            WellKnown::System(SystemType::Uri) => System,
            WellKnown::SystemIo(SystemIoType::InvalidDataException) => System,
            WellKnown::System(
                SystemType::Action_9
                | SystemType::Action_10
                | SystemType::Action_11
                | SystemType::Action_12
                | SystemType::Action_13
                | SystemType::Action_14
                | SystemType::Action_15
                | SystemType::Action_16
                | SystemType::Func_10
                | SystemType::Func_11
                | SystemType::Func_12
                | SystemType::Func_13
                | SystemType::Func_14
                | SystemType::Func_15
                | SystemType::Func_16
                | SystemType::Func_17,
            ) => SystemCore,
            WellKnown::SystemCollectionsGeneric(SystemCollectionsGenericType::HashSet_1) => {
                SystemCore
            }
            WellKnown::SystemCollectionsGeneric(
                SystemCollectionsGenericType::ISet_1
                | SystemCollectionsGenericType::LinkedList_1
                | SystemCollectionsGenericType::Queue_1
                | SystemCollectionsGenericType::Stack_1
                | SystemCollectionsGenericType::SortedDictionary_2
                | SystemCollectionsGenericType::SortedList_2
                | SystemCollectionsGenericType::SortedSet_1,
            ) => System,
            WellKnown::SystemDiagnostics(
                SystemDiagnosticsType::Debug
                | SystemDiagnosticsType::Trace
                | SystemDiagnosticsType::Stopwatch
                | SystemDiagnosticsType::Process
                | SystemDiagnosticsType::ProcessStartInfo,
            ) => System,
            WellKnown::SystemRuntimeCompilerServices(
                SystemRuntimeCompilerServicesType::CallSite
                | SystemRuntimeCompilerServicesType::CallSite_1
                | SystemRuntimeCompilerServicesType::CallSiteBinder
                | SystemRuntimeCompilerServicesType::DynamicAttribute
                | SystemRuntimeCompilerServicesType::StrongBox_1,
            ) => SystemCore,
            WellKnown::SystemRuntimeInteropServices(
                SystemRuntimeInteropServicesType::ComAwareEventInfo,
            ) => SystemCore,
            WellKnown::SystemRuntimeInteropServices(
                SystemRuntimeInteropServicesType::DefaultParameterValueAttribute,
            ) => System,
            WellKnown::SystemThreading(SystemThreadingType::ReaderWriterLockSlim) => SystemCore,
            // The rest of the BCL, and types .NET Framework doesn't have.
            _ => Mscorlib,
        }
    }
}
