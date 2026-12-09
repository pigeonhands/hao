//! The well-known type sub-enums: one fieldless enum per .NET namespace listing
//! its well-known type names. The namespace table in `namespaces.rs` maps each
//! to its [`WellKnown`](super::WellKnown) variant and generates their
//! `from_type_name`/`name`/[`TypeName`](super::TypeName) impls.

use strum::{EnumString, IntoStaticStr};

use crate::TypeRegistry;

/// Well-known types in the `System` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System", module = SystemRuntime, well_known = System)]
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
    #[strum(serialize = "Nullable`1")]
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
    #[strum(serialize = "Func`1")]
    Func_1,
    #[strum(serialize = "Func`2")]
    Func_2,
    #[strum(serialize = "Func`3")]
    Func_3,
    #[strum(serialize = "Func`4")]
    Func_4,
    #[strum(serialize = "Func`5")]
    Func_5,
    #[strum(serialize = "Func`6")]
    Func_6,
    #[strum(serialize = "Func`7")]
    Func_7,
    #[strum(serialize = "Func`8")]
    Func_8,
    #[strum(serialize = "Func`9")]
    Func_9,
    #[strum(serialize = "Func`10")]
    Func_10,
    #[strum(serialize = "Func`11")]
    Func_11,
    #[strum(serialize = "Func`12")]
    Func_12,
    #[strum(serialize = "Func`13")]
    Func_13,
    #[strum(serialize = "Func`14")]
    Func_14,
    #[strum(serialize = "Func`15")]
    Func_15,
    #[strum(serialize = "Func`16")]
    Func_16,
    #[strum(serialize = "Func`17")]
    Func_17,
    Action,
    #[strum(serialize = "Action`1")]
    Action_1,
    #[strum(serialize = "Action`2")]
    Action_2,
    #[strum(serialize = "Action`3")]
    Action_3,
    #[strum(serialize = "Action`4")]
    Action_4,
    #[strum(serialize = "Action`5")]
    Action_5,
    #[strum(serialize = "Action`6")]
    Action_6,
    #[strum(serialize = "Action`7")]
    Action_7,
    #[strum(serialize = "Action`8")]
    Action_8,
    #[strum(serialize = "Action`9")]
    Action_9,
    #[strum(serialize = "Action`10")]
    Action_10,
    #[strum(serialize = "Action`11")]
    Action_11,
    #[strum(serialize = "Action`12")]
    Action_12,
    #[strum(serialize = "Action`13")]
    Action_13,
    #[strum(serialize = "Action`14")]
    Action_14,
    #[strum(serialize = "Action`15")]
    Action_15,
    #[strum(serialize = "Action`16")]
    Action_16,
    Activator,
    AttributeUsageAttribute,
    ParamArrayAttribute,
    NonSerializedAttribute,
    STAThreadAttribute,
    #[strum(serialize = "IEquatable`1")]
    IEquatable_1,
    NotSupportedException,
    Environment,
    IFormatProvider,
    #[strum(serialize = "ValueTuple`1")]
    ValueTuple_1,
    #[strum(serialize = "ValueTuple`2")]
    ValueTuple_2,
    #[strum(serialize = "ValueTuple`3")]
    ValueTuple_3,
    #[strum(serialize = "ValueTuple`4")]
    ValueTuple_4,
    #[strum(serialize = "ValueTuple`5")]
    ValueTuple_5,
    #[strum(serialize = "ValueTuple`6")]
    ValueTuple_6,
    #[strum(serialize = "ValueTuple`7")]
    ValueTuple_7,
    #[strum(serialize = "ValueTuple`8")]
    ValueTuple_8,
    AppDomain,
    ContextBoundObject,
    SerializableAttribute,
    RuntimeMethodHandleInternal,
    #[strum(serialize = "ByReference`1")]
    ByReference_1,
    __ComObject,
    DBNull,
    ObsoleteAttribute,
    #[strum(serialize = "Span`1")]
    Span_1,
    #[strum(serialize = "ReadOnlySpan`1")]
    ReadOnlySpan_1,
    Index,
    Range,
    IAsyncDisposable,

    // Common additions (absent from Roslyn's well-known list).
    #[registry(module = SystemConsole)]
    Console,
    GC,
    GCCollectionMode,
    #[registry(value_type)]
    TimeSpan,
    DateTimeOffset,
    Random,
    Version,
    Uri,
    BitConverter,
    Buffer,
    MathF,
    HashCode,
    EventArgs,
    EventHandler,
    #[strum(serialize = "EventHandler`1")]
    EventHandler_1,
    IComparable,
    #[strum(serialize = "IComparable`1")]
    IComparable_1,
    ICloneable,
    WeakReference,
    #[strum(serialize = "WeakReference`1")]
    WeakReference_1,
    #[strum(serialize = "Lazy`1")]
    Lazy_1,
    #[strum(serialize = "Progress`1")]
    Progress_1,
    #[strum(serialize = "IProgress`1")]
    IProgress_1,
    #[strum(serialize = "Comparison`1")]
    Comparison_1,
    #[strum(serialize = "Predicate`1")]
    Predicate_1,
    #[strum(serialize = "Converter`2")]
    Converter_2,
    StringComparison,
    StringSplitOptions,
    AttributeTargets,
    DateTimeKind,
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
}

/// Well-known types in the `System.Runtime.CompilerServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Runtime.CompilerServices", module = SystemRuntime, well_known = SystemRuntimeCompilerServices)]
pub enum SystemRuntimeCompilerServicesType {
    MethodImplAttribute,
    MethodImplOptions,
    Unsafe,
    CallerMemberNameAttribute,
    CallerLineNumberAttribute,
    CallerFilePathAttribute,
    CallerArgumentExpressionAttribute,
    ModuleInitializerAttribute,
    SkipLocalsInitAttribute,
    #[strum(serialize = "StrongBox`1")]
    StrongBox_1,
    #[strum(serialize = "ConditionalWeakTable`2")]
    ConditionalWeakTable_2,
    IsVolatile,
    FormattableStringFactory,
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
    #[strum(serialize = "CallSite`1")]
    CallSite_1,
    ICriticalNotifyCompletion,
    IAsyncStateMachine,
    AsyncVoidMethodBuilder,
    AsyncTaskMethodBuilder,
    #[strum(serialize = "AsyncTaskMethodBuilder`1")]
    AsyncTaskMethodBuilder_1,
    AsyncStateMachineAttribute,
    IteratorStateMachineAttribute,
    TupleElementNamesAttribute,
    ReferenceAssemblyAttribute,
    TypeForwardedToAttribute,
    IsReadOnlyAttribute,
    IsByRefLikeAttribute,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Collections.Generic", module = SystemCollections, well_known = SystemCollectionsGeneric)]
pub enum SystemCollectionsGenericType {
    #[strum(serialize = "HashSet`1")]
    HashSet_1,
    #[strum(serialize = "Queue`1")]
    Queue_1,
    #[strum(serialize = "Stack`1")]
    Stack_1,
    #[strum(serialize = "LinkedList`1")]
    LinkedList_1,
    #[strum(serialize = "SortedDictionary`2")]
    SortedDictionary_2,
    #[strum(serialize = "SortedList`2")]
    SortedList_2,
    #[strum(serialize = "SortedSet`1")]
    SortedSet_1,
    #[strum(serialize = "ISet`1")]
    ISet_1,
    #[strum(serialize = "IReadOnlySet`1")]
    IReadOnlySet_1,
    #[strum(serialize = "IComparer`1")]
    IComparer_1,
    #[strum(serialize = "IEqualityComparer`1")]
    IEqualityComparer_1,
    #[strum(serialize = "Comparer`1")]
    Comparer_1,
    #[strum(serialize = "IEnumerable`1")]
    #[registry(module = SystemRuntime)]
    IEnumerable_1,
    #[strum(serialize = "IList`1")]
    IList_1,
    #[strum(serialize = "ICollection`1")]
    ICollection_1,
    #[strum(serialize = "IEnumerator`1")]
    #[registry(module = SystemRuntime)]
    IEnumerator_1,
    #[strum(serialize = "IReadOnlyList`1")]
    IReadOnlyList_1,
    #[strum(serialize = "IReadOnlyCollection`1")]
    IReadOnlyCollection_1,
    #[strum(serialize = "EqualityComparer`1")]
    EqualityComparer_1,
    #[strum(serialize = "List`1")]
    List_1,
    #[strum(serialize = "IDictionary`2")]
    IDictionary_2,
    #[strum(serialize = "Dictionary`2")]
    Dictionary_2,
    #[strum(serialize = "IReadOnlyDictionary`2")]
    IReadOnlyDictionary_2,
    #[strum(serialize = "KeyValuePair`2")]
    KeyValuePair_2,
    #[strum(serialize = "IAsyncEnumerable`1")]
    IAsyncEnumerable_1,
    #[strum(serialize = "IAsyncEnumerator`1")]
    IAsyncEnumerator_1,
}

/// Well-known types in the `System.Collections` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Collections", module = SystemCollections, well_known = SystemCollections)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Collections.ObjectModel", module = SystemObjectModel, well_known = SystemCollectionsObjectModel)]
pub enum SystemCollectionsObjectModelType {
    #[strum(serialize = "Collection`1")]
    Collection_1,
    #[strum(serialize = "ReadOnlyCollection`1")]
    ReadOnlyCollection_1,
}

/// Well-known types in the `System.Collections.Specialized` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Collections.Specialized", module = SystemCollections, well_known = SystemCollectionsSpecialized)]
pub enum SystemCollectionsSpecializedType {
    INotifyCollectionChanged,
}

/// Well-known types in the `System.Reflection` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Reflection", module = SystemRuntime, well_known = SystemReflection)]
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
    MethodAttributes,
    FieldAttributes,
    TypeAttributes,
    PropertyAttributes,
    ParameterAttributes,
    MethodImplAttributes,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Diagnostics", module = SystemRuntime, well_known = SystemDiagnostics)]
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
    DebuggerBrowsableState,
    DebuggableAttribute,
}

/// Well-known types in the `System.Runtime.ExceptionServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Runtime.ExceptionServices", module = SystemRuntime, well_known = SystemRuntimeExceptionServices)]
pub enum SystemRuntimeExceptionServicesType {
    ExceptionDispatchInfo,
}

/// Well-known types in the `System.Runtime.InteropServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Runtime.InteropServices", module = SystemRuntimeInteropServices, well_known = SystemRuntimeInteropServices)]
pub enum SystemRuntimeInteropServicesType {
    StructLayoutAttribute,
    UnknownWrapper,
    DispatchWrapper,
    CallingConvention,
    ClassInterfaceAttribute,
    ClassInterfaceType,
    CoClassAttribute,
    ComAwareEventInfo,
    ComEventInterfaceAttribute,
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
    CharSet,
    UnmanagedType,
    VarEnum,
    GCHandle,
    GCHandleType,
    UnmanagedCallersOnlyAttribute,
    LayoutKind,
    SafeHandle,
    HandleRef,
    NativeLibrary,
    MemoryMarshal,
    CollectionsMarshal,
    NativeMemory,
    RuntimeInformation,
    OSPlatform,
    Architecture,
    ComWrappers,
}

/// Well-known types in the `System.Threading.Tasks` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Threading.Tasks", module = SystemThreadingTasks, well_known = SystemThreadingTasks)]
pub enum SystemThreadingTasksType {
    TaskCompletionSource,
    #[strum(serialize = "TaskCompletionSource`1")]
    TaskCompletionSource_1,
    TaskScheduler,
    Parallel,
    TaskFactory,
    TaskStatus,
    TaskCreationOptions,
    TaskContinuationOptions,
    Task,
    #[strum(serialize = "Task`1")]
    Task_1,
    #[strum(serialize = "ValueTask`1")]
    ValueTask_1,
    ValueTask,
}

/// Well-known types in the `System.Threading` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Threading", module = SystemThreading, well_known = SystemThreading)]
pub enum SystemThreadingType {
    Interlocked,
    Monitor,
    Thread,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "Microsoft.CSharp.RuntimeBinder", module = MicrosoftCSharp, well_known = MicrosoftCSharpRuntimeBinder)]
pub enum MicrosoftCSharpRuntimeBinderType {
    Binder,
    CSharpArgumentInfo,
    CSharpArgumentInfoFlags,
    CSharpBinderFlags,
}

/// Well-known types in the `Microsoft.VisualBasic` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "Microsoft.VisualBasic", module = MicrosoftVisualBasic, well_known = MicrosoftVisualBasic)]
pub enum MicrosoftVisualBasicType {
    CallType,
    Embedded,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "Microsoft.VisualBasic.CompilerServices", module = MicrosoftVisualBasic, well_known = MicrosoftVisualBasicCompilerServices)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "Microsoft.VisualBasic.ApplicationServices", module = MicrosoftVisualBasic, well_known = MicrosoftVisualBasicApplicationServices)]
pub enum MicrosoftVisualBasicApplicationServicesType {
    ApplicationBase,
    WindowsFormsApplicationBase,
}

/// Well-known types in the `System.Runtime.InteropServices.WindowsRuntime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Runtime.InteropServices.WindowsRuntime", module = SystemRuntimeInteropServices, well_known = SystemRuntimeInteropServicesWindowsRuntime)]
pub enum SystemRuntimeInteropServicesWindowsRuntimeType {
    EventRegistrationToken,
    #[strum(serialize = "EventRegistrationTokenTable`1")]
    EventRegistrationTokenTable_1,
    WindowsRuntimeMarshal,
    RuntimeClass,
}

/// Well-known types in the `Windows.Foundation` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "Windows.Foundation", module = SystemRuntime, well_known = WindowsFoundation)]
pub enum WindowsFoundationType {
    IAsyncAction,
    #[strum(serialize = "IAsyncActionWithProgress`1")]
    IAsyncActionWithProgress_1,
    #[strum(serialize = "IAsyncOperation`1")]
    IAsyncOperation_1,
    #[strum(serialize = "IAsyncOperationWithProgress`2")]
    IAsyncOperationWithProgress_2,
}

/// Well-known types in the `System.ComponentModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.ComponentModel", module = SystemComponentModelPrimitives, well_known = SystemComponentModel)]
pub enum SystemComponentModelType {
    DesignerSerializationVisibilityAttribute,
    INotifyPropertyChanged,
    EditorBrowsableAttribute,
    EditorBrowsableState,
}

/// Well-known types in the `System.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Linq", module = SystemLinq, well_known = SystemLinq)]
pub enum SystemLinqType {
    Enumerable,
    IQueryable,
    #[strum(serialize = "IQueryable`1")]
    IQueryable_1,
    SystemCore_EnumerableDebugView,
    #[strum(serialize = "SystemCore_EnumerableDebugView`1")]
    SystemCore_EnumerableDebugView_1,
}

/// Well-known types in the `System.Linq.Expressions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Linq.Expressions", module = SystemLinqExpressions, well_known = SystemLinqExpressions)]
pub enum SystemLinqExpressionsType {
    Expression,
    #[strum(serialize = "Expression`1")]
    Expression_1,
    ParameterExpression,
    ElementInit,
    MemberBinding,
    ExpressionType,
}

/// Well-known types in the `System.Xml.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Xml.Linq", module = SystemXmlLinq, well_known = SystemXmlLinq)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Security", module = SystemRuntime, well_known = SystemSecurity)]
pub enum SystemSecurityType {
    UnverifiableCodeAttribute,
}

/// Well-known types in the `System.Security.Permissions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Security.Permissions", module = SystemRuntime, well_known = SystemSecurityPermissions)]
pub enum SystemSecurityPermissionsType {
    SecurityAction,
    SecurityAttribute,
    SecurityPermissionAttribute,
    PermissionSetAttribute,
}

/// Well-known types in the `System.Windows.Forms` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Windows.Forms", module = SystemWindowsForms, well_known = SystemWindowsForms)]
pub enum SystemWindowsFormsType {
    Form,
    Application,
}

/// Well-known types in the `System.Runtime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Runtime", module = SystemRuntime, well_known = SystemRuntime)]
pub enum SystemRuntimeType {
    GCLatencyMode,
}

/// Well-known types in the `System.Text` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Text", module = SystemRuntime, well_known = SystemText)]
pub enum SystemTextType {
    Encoding,
    StringBuilder,
    Rune,
    UTF8Encoding,
    UnicodeEncoding,
    ASCIIEncoding,
    NormalizationForm,
}

/// Well-known types nested inside `System.Text.StringBuilder`. A nested type's
/// metadata namespace is empty; its enclosing type is given by the `nested`
/// section of the namespace table (`namespaces.rs`).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "", module = SystemRuntime, well_known = StringBuilderNested)]
pub enum StringBuilderNestedType {
    AppendInterpolatedStringHandler,
}

/// Well-known types in the `System.Threading.Tasks.Sources` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Threading.Tasks.Sources", module = SystemThreadingTasks, well_known = SystemThreadingTasksSources)]
pub enum SystemThreadingTasksSourcesType {
    #[strum(serialize = "ManualResetValueTaskSourceCore`1")]
    ManualResetValueTaskSourceCore_1,
    ValueTaskSourceStatus,
    ValueTaskSourceOnCompletedFlags,
    #[strum(serialize = "IValueTaskSource`1")]
    IValueTaskSource_1,
    IValueTaskSource,
}

/// Well-known types in the `System.IO` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.IO", module = SystemRuntime, well_known = SystemIo)]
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
    FileMode,
    FileAccess,
    FileShare,
    SeekOrigin,
    IOException,
    FileNotFoundException,
    DirectoryNotFoundException,
}

/// Well-known types in the `System.Globalization` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Globalization", module = SystemRuntime, well_known = SystemGlobalization)]
pub enum SystemGlobalizationType {
    CultureInfo,
    NumberStyles,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = "System.Security.Cryptography", module = SystemSecurityCryptography, well_known = SystemSecurityCryptography)]
pub enum SystemSecurityCryptographyType {
    RSA,
    SHA256,
    HashAlgorithmName,
    RSASignaturePadding,
}
