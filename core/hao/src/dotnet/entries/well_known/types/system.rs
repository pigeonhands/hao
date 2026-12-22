//! The registry of the `System` namespace itself.

use super::super::WellKnownNamespace;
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

    // Other commonly used types.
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
    OperationCanceledException,
    TimeoutException,
    DivideByZeroException,
    ArithmeticException,
    TypeInitializationException,
    ThreadStaticAttribute,
    IConvertible,
    ISpanFormattable,
}
