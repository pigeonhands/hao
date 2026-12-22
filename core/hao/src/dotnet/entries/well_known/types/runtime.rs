//! The `System.Runtime.*` namespaces (compiler services, exception services,
//! interop, WinRT interop) and `Windows.Foundation`, with the nested awaiter types.

use super::super::{WellKnown, WellKnownNamespace};
use crate::TypeRegistry;

/// Well-known types in the `System.Runtime.CompilerServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeCompilerServices, module = SystemRuntime)]
pub enum SystemRuntimeCompilerServicesType {
    SwitchExpressionException,
    MethodImplAttribute,
    #[registry(value_type)]
    MethodImplOptions,
    Unsafe,
    CallerMemberNameAttribute,
    CallerLineNumberAttribute,
    CallerFilePathAttribute,
    CallerArgumentExpressionAttribute,
    ModuleInitializerAttribute,
    SkipLocalsInitAttribute,
    #[registry(name = "StrongBox`1")]
    StrongBox_1,
    #[registry(name = "ConditionalWeakTable`2")]
    ConditionalWeakTable_2,
    IsVolatile,
    FormattableStringFactory,
    #[registry(value_type)]
    DefaultInterpolatedStringHandler,
    RuntimeHelpers,
    SuppressIldasmAttribute,
    DateTimeConstantAttribute,
    DecimalConstantAttribute,
    #[registry(module = SystemRuntimeInteropServices)]
    IUnknownConstantAttribute,
    #[registry(module = SystemRuntimeInteropServices)]
    IDispatchConstantAttribute,
    ExtensionAttribute,
    INotifyCompletion,
    InternalsVisibleToAttribute,
    CompilerGeneratedAttribute,
    AccessedThroughPropertyAttribute,
    CompilationRelaxationsAttribute,
    RuntimeCompatibilityAttribute,
    UnsafeValueTypeAttribute,
    FixedBufferAttribute,
    #[registry(module = SystemLinqExpressions)]
    DynamicAttribute,
    #[registry(module = SystemLinqExpressions)]
    CallSiteBinder,
    #[registry(module = SystemLinqExpressions)]
    CallSite,
    #[registry(name = "CallSite`1")]
    #[registry(module = SystemLinqExpressions)]
    CallSite_1,
    ICriticalNotifyCompletion,
    IAsyncStateMachine,
    #[registry(value_type)]
    AsyncVoidMethodBuilder,
    #[registry(value_type)]
    AsyncTaskMethodBuilder,
    #[registry(name = "AsyncTaskMethodBuilder`1")]
    #[registry(value_type)]
    AsyncTaskMethodBuilder_1,
    #[registry(value_type)]
    TaskAwaiter,
    #[registry(name = "TaskAwaiter`1")]
    #[registry(value_type)]
    TaskAwaiter_1,
    #[registry(value_type)]
    ConfiguredTaskAwaitable,
    #[registry(name = "ConfiguredTaskAwaitable`1")]
    #[registry(value_type)]
    ConfiguredTaskAwaitable_1,
    #[registry(value_type)]
    YieldAwaitable,
    AsyncStateMachineAttribute,
    IteratorStateMachineAttribute,
    TupleElementNamesAttribute,
    ReferenceAssemblyAttribute,
    TypeForwardedToAttribute,
    IsReadOnlyAttribute,
    IsByRefLikeAttribute,
    #[registry(value_type)]
    AsyncIteratorMethodBuilder,
    AsyncIteratorStateMachineAttribute,
    NullableAttribute,
    IsUnmanagedAttribute,
    CallConvCdecl,
    CallConvStdcall,
    CallConvThiscall,
    CallConvFastcall,
    CallConvSuppressGCTransition,
    CallConvMemberFunction,
}

/// Well-known types in the `System.Runtime.ExceptionServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeExceptionServices, module = SystemRuntime)]
pub enum SystemRuntimeExceptionServicesType {
    ExceptionDispatchInfo,
}

/// Well-known types in the `System.Runtime.InteropServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeInteropServices, module = SystemRuntimeInteropServices)]
pub enum SystemRuntimeInteropServicesType {
    #[registry(module = SystemRuntime)]
    StructLayoutAttribute,
    UnknownWrapper,
    DispatchWrapper,
    #[registry(value_type)]
    CallingConvention,
    ClassInterfaceAttribute,
    #[registry(value_type)]
    ClassInterfaceType,
    CoClassAttribute,
    ComAwareEventInfo,
    ComEventInterfaceAttribute,
    #[registry(value_type)]
    ComInterfaceType,
    ComSourceInterfacesAttribute,
    #[registry(module = SystemRuntime)]
    ComVisibleAttribute,
    DispIdAttribute,
    GuidAttribute,
    InterfaceTypeAttribute,
    Marshal,
    TypeIdentifierAttribute,
    BestFitMappingAttribute,
    DefaultParameterValueAttribute,
    LCIDConversionAttribute,
    UnmanagedFunctionPointerAttribute,
    ComImportAttribute,
    DllImportAttribute,
    #[registry(module = SystemRuntime)]
    FieldOffsetAttribute,
    #[registry(module = SystemRuntime)]
    InAttribute,
    MarshalAsAttribute,
    OptionalAttribute,
    #[registry(module = SystemRuntime)]
    OutAttribute,
    PreserveSigAttribute,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    CharSet,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    UnmanagedType,
    #[registry(value_type)]
    VarEnum,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    GCHandle,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    GCHandleType,
    UnmanagedCallersOnlyAttribute,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    LayoutKind,
    #[registry(module = SystemRuntime)]
    SafeHandle,
    #[registry(value_type)]
    HandleRef,
    NativeLibrary,
    #[registry(module = SystemRuntime)]
    MemoryMarshal,
    CollectionsMarshal,
    NativeMemory,
    #[registry(module = SystemRuntime)]
    RuntimeInformation,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    OSPlatform,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    Architecture,
    ComWrappers,
}

/// Well-known types in the `System.Runtime.InteropServices.WindowsRuntime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeInteropServicesWindowsRuntime, module = SystemRuntimeInteropServices)]
pub enum SystemRuntimeInteropServicesWindowsRuntimeType {
    #[registry(value_type)]
    EventRegistrationToken,
    #[registry(name = "EventRegistrationTokenTable`1")]
    EventRegistrationTokenTable_1,
    WindowsRuntimeMarshal,
    RuntimeClass,
}

/// Well-known types in the `Windows.Foundation` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::WindowsFoundation, module = SystemRuntime)]
pub enum WindowsFoundationType {
    IAsyncAction,
    #[registry(name = "IAsyncActionWithProgress`1")]
    IAsyncActionWithProgress_1,
    #[registry(name = "IAsyncOperation`1")]
    IAsyncOperation_1,
    #[registry(name = "IAsyncOperationWithProgress`2")]
    IAsyncOperationWithProgress_2,
}

/// Well-known types in the `System.Runtime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntime, module = SystemRuntime)]
pub enum SystemRuntimeType {
    #[registry(value_type)]
    GCLatencyMode,
}

/// Well-known awaiters nested inside the `System.Runtime.CompilerServices`
/// awaitables: what `ConfigureAwait(…)` and `Task.Yield()` hand to `await`.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeCompilerServices, member_of = WellKnown, module = SystemRuntime)]
pub enum AwaitableNestedType {
    #[registry(nested_in = SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable)]
    #[registry(value_type)]
    ConfiguredTaskAwaiter,
    /// `ConfiguredTaskAwaitable<TResult>.ConfiguredTaskAwaiter`.
    #[registry(name = "ConfiguredTaskAwaiter")]
    #[registry(nested_in = SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1)]
    #[registry(value_type)]
    ConfiguredTaskAwaiter_1,
    #[registry(nested_in = SystemRuntimeCompilerServicesType::YieldAwaitable)]
    #[registry(value_type)]
    YieldAwaiter,
}
