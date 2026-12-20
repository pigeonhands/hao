//! The well-known type registries: one fieldless enum per .NET namespace listing
//! its well-known type names (plus one per type with nested types), each naming
//! its [`WellKnownNamespace`](super::WellKnownNamespace) variant. That enum, in
//! `namespaces.rs`, lists them and generates the [`WellKnown`](super::WellKnown)
//! aggregate that wraps them.

use super::{WellKnown, WellKnownNamespace};
use crate::TypeRegistry;

/// Well-known types in the `System` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::System, module = SystemRuntime)]
pub enum SystemType {
    Object,
    Enum,
    MulticastDelegate,
    Delegate,
    ValueType,
    Void,
    #[registry(value_type)]
    Boolean,
    #[registry(value_type)]
    Char,
    #[registry(value_type)]
    SByte,
    #[registry(value_type)]
    Byte,
    #[registry(value_type)]
    Int16,
    #[registry(value_type)]
    UInt16,
    #[registry(value_type)]
    Int32,
    #[registry(value_type)]
    UInt32,
    #[registry(value_type)]
    Int64,
    #[registry(value_type)]
    UInt64,
    #[registry(value_type)]
    Decimal,
    #[registry(value_type)]
    Single,
    #[registry(value_type)]
    Double,
    String,
    #[registry(value_type)]
    IntPtr,
    #[registry(value_type)]
    UIntPtr,
    Array,
    #[registry(name = "Nullable`1")]
    #[registry(value_type)]
    Nullable_1,
    #[registry(value_type)]
    DateTime,
    IDisposable,
    #[registry(value_type)]
    TypedReference,
    #[registry(value_type)]
    ArgIterator,
    #[registry(value_type)]
    RuntimeArgumentHandle,
    #[registry(value_type)]
    RuntimeFieldHandle,
    #[registry(value_type)]
    RuntimeMethodHandle,
    #[registry(value_type)]
    RuntimeTypeHandle,
    IAsyncResult,
    AsyncCallback,
    Math,
    Attribute,
    CLSCompliantAttribute,
    Convert,
    Exception,
    FlagsAttribute,
    FormattableString,
    #[registry(value_type)]
    Guid,
    IFormattable,
    MarshalByRefObject,
    Type,
    #[registry(name = "Func`1")]
    Func_1,
    #[registry(name = "Func`2")]
    Func_2,
    #[registry(name = "Func`3")]
    Func_3,
    #[registry(name = "Func`4")]
    Func_4,
    #[registry(name = "Func`5")]
    Func_5,
    #[registry(name = "Func`6")]
    Func_6,
    #[registry(name = "Func`7")]
    Func_7,
    #[registry(name = "Func`8")]
    Func_8,
    #[registry(name = "Func`9")]
    Func_9,
    #[registry(name = "Func`10")]
    Func_10,
    #[registry(name = "Func`11")]
    Func_11,
    #[registry(name = "Func`12")]
    Func_12,
    #[registry(name = "Func`13")]
    Func_13,
    #[registry(name = "Func`14")]
    Func_14,
    #[registry(name = "Func`15")]
    Func_15,
    #[registry(name = "Func`16")]
    Func_16,
    #[registry(name = "Func`17")]
    Func_17,
    Action,
    #[registry(name = "Action`1")]
    Action_1,
    #[registry(name = "Action`2")]
    Action_2,
    #[registry(name = "Action`3")]
    Action_3,
    #[registry(name = "Action`4")]
    Action_4,
    #[registry(name = "Action`5")]
    Action_5,
    #[registry(name = "Action`6")]
    Action_6,
    #[registry(name = "Action`7")]
    Action_7,
    #[registry(name = "Action`8")]
    Action_8,
    #[registry(name = "Action`9")]
    Action_9,
    #[registry(name = "Action`10")]
    Action_10,
    #[registry(name = "Action`11")]
    Action_11,
    #[registry(name = "Action`12")]
    Action_12,
    #[registry(name = "Action`13")]
    Action_13,
    #[registry(name = "Action`14")]
    Action_14,
    #[registry(name = "Action`15")]
    Action_15,
    #[registry(name = "Action`16")]
    Action_16,
    Activator,
    AttributeUsageAttribute,
    ParamArrayAttribute,
    NonSerializedAttribute,
    STAThreadAttribute,
    #[registry(name = "IEquatable`1")]
    IEquatable_1,
    NotSupportedException,
    Environment,
    IFormatProvider,
    #[registry(name = "ValueTuple`1")]
    #[registry(value_type)]
    ValueTuple_1,
    #[registry(name = "ValueTuple`2")]
    #[registry(value_type)]
    ValueTuple_2,
    #[registry(name = "ValueTuple`3")]
    #[registry(value_type)]
    ValueTuple_3,
    #[registry(name = "ValueTuple`4")]
    #[registry(value_type)]
    ValueTuple_4,
    #[registry(name = "ValueTuple`5")]
    #[registry(value_type)]
    ValueTuple_5,
    #[registry(name = "ValueTuple`6")]
    #[registry(value_type)]
    ValueTuple_6,
    #[registry(name = "ValueTuple`7")]
    #[registry(value_type)]
    ValueTuple_7,
    #[registry(name = "ValueTuple`8")]
    #[registry(value_type)]
    ValueTuple_8,
    AppDomain,
    ContextBoundObject,
    SerializableAttribute,
    #[registry(value_type)]
    RuntimeMethodHandleInternal,
    #[registry(name = "ByReference`1")]
    #[registry(value_type)]
    ByReference_1,
    __ComObject,
    DBNull,
    ObsoleteAttribute,
    #[registry(name = "Span`1")]
    #[registry(value_type)]
    Span_1,
    #[registry(name = "ReadOnlySpan`1")]
    #[registry(value_type)]
    ReadOnlySpan_1,
    #[registry(value_type)]
    Index,
    #[registry(value_type)]
    Range,
    IAsyncDisposable,

    // Common additions (absent from Roslyn's well-known list).
    #[registry(module = SystemConsole)]
    Console,
    GC,
    #[registry(value_type)]
    GCCollectionMode,
    #[registry(value_type)]
    TimeSpan,
    #[registry(value_type)]
    DateTimeOffset,
    Random,
    Version,
    Uri,
    BitConverter,
    Buffer,
    MathF,
    #[registry(value_type)]
    HashCode,
    EventArgs,
    EventHandler,
    #[registry(name = "EventHandler`1")]
    EventHandler_1,
    IComparable,
    #[registry(name = "IComparable`1")]
    IComparable_1,
    ICloneable,
    WeakReference,
    #[registry(name = "WeakReference`1")]
    WeakReference_1,
    #[registry(name = "Lazy`1")]
    Lazy_1,
    #[registry(name = "Progress`1")]
    Progress_1,
    #[registry(name = "IProgress`1")]
    IProgress_1,
    #[registry(name = "Comparison`1")]
    Comparison_1,
    #[registry(name = "Predicate`1")]
    Predicate_1,
    #[registry(name = "Converter`2")]
    Converter_2,
    #[registry(value_type)]
    StringComparison,
    #[registry(value_type)]
    StringSplitOptions,
    #[registry(value_type)]
    AttributeTargets,
    #[registry(value_type)]
    DateTimeKind,
    #[registry(value_type)]
    DayOfWeek,
    #[registry(value_type)]
    MidpointRounding,
    ArgumentException,
    ArgumentNullException,
    ArgumentOutOfRangeException,
    InvalidOperationException,
    NullReferenceException,
    IndexOutOfRangeException,
    NotImplementedException,
    FormatException,
    OverflowException,
    InvalidCastException,
    SystemException,
    AggregateException,
    ObjectDisposedException,
    TimeoutException,
    DivideByZeroException,
    ArithmeticException,
    IConvertible,
    ISpanFormattable,
}

/// Well-known types in the `System.Runtime.CompilerServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemRuntimeCompilerServices, module = SystemRuntime)]
pub enum SystemRuntimeCompilerServicesType {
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
    IUnknownConstantAttribute,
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
    DynamicAttribute,
    CallSiteBinder,
    CallSite,
    #[registry(name = "CallSite`1")]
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

/// Well-known types in the `System.Collections.Generic` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsGeneric, module = SystemCollections)]
pub enum SystemCollectionsGenericType {
    #[registry(name = "HashSet`1")]
    HashSet_1,
    #[registry(name = "Queue`1")]
    Queue_1,
    #[registry(name = "Stack`1")]
    Stack_1,
    #[registry(name = "LinkedList`1")]
    LinkedList_1,
    #[registry(name = "SortedDictionary`2")]
    SortedDictionary_2,
    #[registry(name = "SortedList`2")]
    SortedList_2,
    #[registry(name = "SortedSet`1")]
    SortedSet_1,
    #[registry(name = "ISet`1")]
    ISet_1,
    #[registry(name = "IReadOnlySet`1")]
    IReadOnlySet_1,
    #[registry(name = "IComparer`1")]
    IComparer_1,
    #[registry(name = "IEqualityComparer`1")]
    IEqualityComparer_1,
    #[registry(name = "Comparer`1")]
    Comparer_1,
    #[registry(name = "IEnumerable`1")]
    #[registry(module = SystemRuntime)]
    IEnumerable_1,
    #[registry(name = "IList`1")]
    IList_1,
    #[registry(name = "ICollection`1")]
    ICollection_1,
    #[registry(name = "IEnumerator`1")]
    #[registry(module = SystemRuntime)]
    IEnumerator_1,
    #[registry(name = "IReadOnlyList`1")]
    IReadOnlyList_1,
    #[registry(name = "IReadOnlyCollection`1")]
    IReadOnlyCollection_1,
    #[registry(name = "EqualityComparer`1")]
    EqualityComparer_1,
    #[registry(name = "List`1")]
    List_1,
    #[registry(name = "IDictionary`2")]
    IDictionary_2,
    #[registry(name = "Dictionary`2")]
    Dictionary_2,
    #[registry(name = "IReadOnlyDictionary`2")]
    IReadOnlyDictionary_2,
    #[registry(name = "KeyValuePair`2")]
    #[registry(value_type)]
    KeyValuePair_2,
    #[registry(name = "IAsyncEnumerable`1")]
    IAsyncEnumerable_1,
    #[registry(name = "IAsyncEnumerator`1")]
    IAsyncEnumerator_1,
}

/// Well-known types in the `System.Collections` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollections, module = SystemCollections)]
pub enum SystemCollectionsType {
    Hashtable,
    #[registry(module = SystemRuntime)]
    ArrayList,
    IDictionary,
    IComparer,
    IEqualityComparer,
    Queue,
    Stack,
    BitArray,
    #[registry(value_type)]
    DictionaryEntry,
    #[registry(module = SystemRuntime)]
    IEnumerator,
    #[registry(module = SystemRuntime)]
    IEnumerable,
    IList,
    ICollection,
}

/// Well-known types in the `System.Collections.ObjectModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsObjectModel, module = SystemObjectModel)]
pub enum SystemCollectionsObjectModelType {
    #[registry(name = "Collection`1")]
    Collection_1,
    #[registry(name = "ReadOnlyCollection`1")]
    ReadOnlyCollection_1,
}

/// Well-known types in the `System.Collections.Specialized` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsSpecialized, module = SystemCollections)]
pub enum SystemCollectionsSpecializedType {
    INotifyCollectionChanged,
}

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
    Trace,
    ConditionalAttribute,
    StackTrace,
    StackFrame,
    Process,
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
    FieldOffsetAttribute,
    InAttribute,
    MarshalAsAttribute,
    OptionalAttribute,
    OutAttribute,
    PreserveSigAttribute,
    #[registry(value_type)]
    CharSet,
    #[registry(value_type)]
    UnmanagedType,
    #[registry(value_type)]
    VarEnum,
    #[registry(value_type)]
    GCHandle,
    #[registry(value_type)]
    GCHandleType,
    UnmanagedCallersOnlyAttribute,
    #[registry(value_type)]
    LayoutKind,
    SafeHandle,
    #[registry(value_type)]
    HandleRef,
    NativeLibrary,
    MemoryMarshal,
    CollectionsMarshal,
    NativeMemory,
    // RuntimeInformation/OSPlatform physically live in System.Private.CoreLib on
    // modern .NET (the System.Runtime.InteropServices facade only forwards them),
    // so reference CoreLib directly — a ref to the facade fails to load at runtime.
    #[registry(module = SystemPrivateCoreLib)]
    RuntimeInformation,
    #[registry(value_type)]
    #[registry(module = SystemPrivateCoreLib)]
    OSPlatform,
    #[registry(value_type)]
    Architecture,
    ComWrappers,
}

/// Well-known types in the `System.Threading.Tasks` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemThreadingTasks, module = SystemThreadingTasks)]
pub enum SystemThreadingTasksType {
    TaskCompletionSource,
    #[registry(name = "TaskCompletionSource`1")]
    TaskCompletionSource_1,
    TaskScheduler,
    Parallel,
    TaskFactory,
    #[registry(value_type)]
    TaskStatus,
    #[registry(value_type)]
    TaskCreationOptions,
    #[registry(value_type)]
    TaskContinuationOptions,
    Task,
    #[registry(name = "Task`1")]
    Task_1,
    #[registry(name = "ValueTask`1")]
    #[registry(value_type)]
    ValueTask_1,
    #[registry(value_type)]
    ValueTask,
}

/// Well-known types in the `System.Threading` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemThreading, module = SystemThreading)]
pub enum SystemThreadingType {
    Interlocked,
    Monitor,
    Thread,
    #[registry(value_type)]
    CancellationToken,
    CancellationTokenSource,
    SemaphoreSlim,
    ManualResetEventSlim,
    ManualResetEvent,
    AutoResetEvent,
    Mutex,
    Volatile,
    WaitHandle,
    ThreadPool,
    SynchronizationContext,
    ThreadStart,
    ParameterizedThreadStart,
    ReaderWriterLockSlim,
    EventWaitHandle,
}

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

/// Well-known types in the `System.ComponentModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemComponentModel, module = SystemComponentModelPrimitives)]
pub enum SystemComponentModelType {
    DesignerSerializationVisibilityAttribute,
    INotifyPropertyChanged,
    EditorBrowsableAttribute,
    #[registry(value_type)]
    EditorBrowsableState,
}

/// Well-known types in the `System.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemLinq, module = SystemLinq)]
pub enum SystemLinqType {
    Enumerable,
    #[registry(name = "IOrderedEnumerable`1")]
    IOrderedEnumerable_1,
    IQueryable,
    #[registry(name = "IQueryable`1")]
    IQueryable_1,
    SystemCore_EnumerableDebugView,
    #[registry(name = "SystemCore_EnumerableDebugView`1")]
    SystemCore_EnumerableDebugView_1,
}

/// Well-known types in the `System.Linq.Expressions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemLinqExpressions, module = SystemLinqExpressions)]
pub enum SystemLinqExpressionsType {
    Expression,
    #[registry(name = "Expression`1")]
    Expression_1,
    ParameterExpression,
    ElementInit,
    MemberBinding,
    #[registry(value_type)]
    ExpressionType,
}

/// Well-known types in the `System.Xml.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemXmlLinq, module = SystemXmlLinq)]
pub enum SystemXmlLinqType {
    Extensions,
    XAttribute,
    XCData,
    XComment,
    XContainer,
    XDeclaration,
    XDocument,
    XElement,
    XName,
    XNamespace,
    XObject,
    XProcessingInstruction,
}

/// Well-known types in the `System.Security` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurity, module = SystemRuntime)]
pub enum SystemSecurityType {
    UnverifiableCodeAttribute,
}

/// Well-known types in the `System.Security.Permissions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurityPermissions, module = SystemRuntime)]
pub enum SystemSecurityPermissionsType {
    #[registry(value_type)]
    SecurityAction,
    SecurityAttribute,
    SecurityPermissionAttribute,
    PermissionSetAttribute,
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

/// Well-known types in the `System.Numerics` namespace. Each variant is the .NET
/// type name.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemNumerics, module = SystemRuntime)]
pub enum SystemNumericsType {
    BitOperations,
}

/// Well-known types in the `System.Text` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemText, module = SystemRuntime)]
pub enum SystemTextType {
    Encoding,
    StringBuilder,
    #[registry(value_type)]
    Rune,
    UTF8Encoding,
    UnicodeEncoding,
    ASCIIEncoding,
    #[registry(value_type)]
    NormalizationForm,
}

/// Well-known types nested inside `System.Text.StringBuilder`. A nested type's
/// metadata namespace is empty; its enclosing type is given per-variant by
/// `#[registry(nested_in = ..)]` (a cross-enum path to the enclosing type).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemText, member_of = WellKnown, module = SystemRuntime)]
pub enum StringBuilderNestedType {
    #[registry(nested_in = SystemTextType::StringBuilder)]
    #[registry(value_type)]
    AppendInterpolatedStringHandler,
}

/// Well-known types nested inside `System.Collections.Generic.List<T>`.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsGeneric, member_of = WellKnown, module = SystemCollections)]
pub enum ListNestedType {
    #[registry(nested_in = SystemCollectionsGenericType::List_1)]
    #[registry(value_type)]
    Enumerator,
}

/// Well-known types in the `System.Threading.Tasks.Sources` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemThreadingTasksSources, module = SystemThreadingTasks)]
pub enum SystemThreadingTasksSourcesType {
    #[registry(name = "ManualResetValueTaskSourceCore`1")]
    #[registry(value_type)]
    ManualResetValueTaskSourceCore_1,
    #[registry(value_type)]
    ValueTaskSourceStatus,
    #[registry(value_type)]
    ValueTaskSourceOnCompletedFlags,
    #[registry(name = "IValueTaskSource`1")]
    IValueTaskSource_1,
    IValueTaskSource,
}

/// Well-known types in the `System.IO` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemIo, module = SystemRuntime)]
pub enum SystemIoType {
    Path,
    File,
    Directory,
    FileInfo,
    DirectoryInfo,
    Stream,
    MemoryStream,
    FileStream,
    StreamReader,
    StreamWriter,
    BinaryReader,
    BinaryWriter,
    TextReader,
    TextWriter,
    #[registry(value_type)]
    FileMode,
    #[registry(value_type)]
    FileAccess,
    #[registry(value_type)]
    FileShare,
    #[registry(value_type)]
    SeekOrigin,
    IOException,
    FileNotFoundException,
    DirectoryNotFoundException,
}

/// Well-known types in the `System.IO.Compression` namespace.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemIoCompression, module = SystemIoCompression)]
pub enum SystemIoCompressionType {
    DeflateStream,
    GZipStream,
    /// `CompressionMode` is an `enum` (a value type): `Decompress = 0`, `Compress = 1`.
    #[registry(value_type)]
    CompressionMode,
    /// `CompressionLevel` is an `enum` (a value type), used by the write-side ctors.
    #[registry(value_type)]
    CompressionLevel,
}

/// Well-known types in the `System.Globalization` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemGlobalization, module = SystemRuntime)]
pub enum SystemGlobalizationType {
    CultureInfo,
    #[registry(value_type)]
    NumberStyles,
    #[registry(value_type)]
    DateTimeStyles,
    NumberFormatInfo,
    DateTimeFormatInfo,
    CompareInfo,
    RegionInfo,
    TextInfo,
    Calendar,
}

/// Well-known types in the `System.Security.Cryptography` namespace.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurityCryptography, module = SystemSecurityCryptography)]
pub enum SystemSecurityCryptographyType {
    RSA,
    SHA256,
    SHA1,
    MD5,
    /// The abstract base of every hash algorithm; `ComputeHash` is declared here
    /// and inherited by `SHA256`/`SHA1`/`MD5`.
    HashAlgorithm,
    /// `HashAlgorithmName` is a `readonly struct`, so it must emit as `valuetype`;
    /// otherwise `get_SHA256`'s return type (and `RSA.VerifyHash`'s parameter) carry
    /// `class` and the member refs fail to bind at runtime (`MissingMethodException`).
    #[registry(value_type)]
    HashAlgorithmName,
    RSASignaturePadding,
}
