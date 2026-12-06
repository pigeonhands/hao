//! The well-known type sub-enums: one fieldless enum per .NET namespace listing
//! its well-known type names. The namespace table in `namespaces.rs` maps each
//! to its [`WellKnown`](super::WellKnown) variant and generates their
//! `from_type_name`/`name`/[`TypeName`](super::TypeName) impls.

use strum::{EnumString, IntoStaticStr};

/// Well-known types in the `System` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemType {
    Object,
    Enum,
    MulticastDelegate,
    Delegate,
    ValueType,
    Void,
    Boolean,
    Char,
    SByte,
    Byte,
    Int16,
    UInt16,
    Int32,
    UInt32,
    Int64,
    UInt64,
    Decimal,
    Single,
    Double,
    String,
    IntPtr,
    UIntPtr,
    Array,
    #[strum(serialize = "Nullable`1")]
    Nullable_1,
    DateTime,
    IDisposable,
    TypedReference,
    ArgIterator,
    RuntimeArgumentHandle,
    RuntimeFieldHandle,
    RuntimeMethodHandle,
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
    Console,
    GC,
    GCCollectionMode,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
    IEnumerable_1,
    #[strum(serialize = "IList`1")]
    IList_1,
    #[strum(serialize = "ICollection`1")]
    ICollection_1,
    #[strum(serialize = "IEnumerator`1")]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemCollectionsType {
    Hashtable,
    ArrayList,
    IDictionary,
    IComparer,
    IEqualityComparer,
    Queue,
    Stack,
    BitArray,
    DictionaryEntry,
    IEnumerator,
    IEnumerable,
    IList,
    ICollection,
}

/// Well-known types in the `System.Collections.ObjectModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemCollectionsObjectModelType {
    #[strum(serialize = "Collection`1")]
    Collection_1,
    #[strum(serialize = "ReadOnlyCollection`1")]
    ReadOnlyCollection_1,
}

/// Well-known types in the `System.Collections.Specialized` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemCollectionsSpecializedType {
    INotifyCollectionChanged,
}

/// Well-known types in the `System.Reflection` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemReflectionType {
    PropertyInfo,
    EventInfo,
    ParameterInfo,
    Module,
    AssemblyName,
    TypeInfo,
    CustomAttributeData,
    Pointer,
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemRuntimeExceptionServicesType {
    ExceptionDispatchInfo,
}

/// Well-known types in the `System.Runtime.InteropServices` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum MicrosoftCSharpRuntimeBinderType {
    Binder,
    CSharpArgumentInfo,
    CSharpArgumentInfoFlags,
    CSharpBinderFlags,
}

/// Well-known types in the `Microsoft.VisualBasic` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum MicrosoftVisualBasicApplicationServicesType {
    ApplicationBase,
    WindowsFormsApplicationBase,
}

/// Well-known types in the `System.Runtime.InteropServices.WindowsRuntime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemComponentModelType {
    DesignerSerializationVisibilityAttribute,
    INotifyPropertyChanged,
    EditorBrowsableAttribute,
    EditorBrowsableState,
}

/// Well-known types in the `System.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemSecurityType {
    UnverifiableCodeAttribute,
}

/// Well-known types in the `System.Security.Permissions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemSecurityPermissionsType {
    SecurityAction,
    SecurityAttribute,
    SecurityPermissionAttribute,
    PermissionSetAttribute,
}

/// Well-known types in the `System.Windows.Forms` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemWindowsFormsType {
    Form,
    Application,
}

/// Well-known types in the `System.Runtime` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemRuntimeType {
    GCLatencyMode,
}

/// Well-known types in the `System.Text` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum StringBuilderNestedType {
    AppendInterpolatedStringHandler,
}

/// Well-known types in the `System.Threading.Tasks.Sources` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum SystemSecurityCryptographyType {
    RSA,
    SHA256,
    HashAlgorithmName,
    RSASignaturePadding,
}
