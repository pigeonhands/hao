//! A small vocabulary of common BCL methods that carry their signature, so a
//! caller imports e.g. `Console.WriteLine(string)` in one line without writing
//! the [`MethodSig`](crate::dotnet::signature::MethodSig) by hand.
//!
//! Mirrors [`WellKnown`](super::WellKnown): a top-level
//! [`WellKnownMethod`] keyed by declaring type, each wrapping a per-type method
//! sub-enum, all static metadata. Import a member into a module with
//! [`Module::import_well_known_method`](crate::Module::import_well_known_method).
//!
//! Each group is an enum deriving [`MethodRegistry`](crate::MethodRegistry),
//! `#[registry(on = <WellKnown>, member_of = WellKnownMethod::Group)]`, with a
//! line per method, `#[sig(static|instance|ctor "<.NET name>" (params) -> ret)]`
//! (see the derive for the full type syntax: primitives such as `void`, `i32`
//! or `string`, a named type `{ <WellKnown> }`, arrays, by-refs and generic
//! instances). The groups are folded into [`WellKnownMethod`] by the
//! `well_known_methods_aggregate!` invocation.

mod collections;
mod convert;
mod crypto;
mod exception;
mod interop;
mod io;
mod math;
mod number;
mod primitive;
mod reflection;
mod reflection_emit;
mod runtime;
mod system;
mod text;
mod threading;
mod value;

pub use collections::*;
pub use convert::*;
pub use crypto::*;
pub use exception::*;
pub use interop::*;
pub use io::*;
pub use math::*;
pub use number::*;
pub use primitive::*;
pub use reflection::*;
pub use reflection_emit::*;
pub use runtime::*;
pub use system::*;
pub use text::*;
pub use threading::*;
pub use value::*;

use super::{
    AwaitableNestedType, ListNestedType, StringBuilderNestedType, SystemCollectionsGenericType,
    SystemCollectionsType, SystemDiagnosticsType, SystemIoCompressionType, SystemIoType,
    SystemLinqType, SystemNumericsType, SystemReflectionEmitType, SystemReflectionType,
    SystemRuntimeCompilerServicesType, SystemRuntimeExceptionServicesType,
    SystemRuntimeInteropServicesType, SystemSecurityCryptographyType, SystemTextType,
    SystemThreadingTasksType, SystemThreadingType, SystemType, WellKnown,
};

// The vocabulary. Each group is a `#[derive(MethodRegistry)]` enum; the
// `well_known_methods_aggregate!` invocation folds them into `WellKnownMethod`.
// Which assembly a declaring type lives in comes from the type
// (`WellKnown::module`), not from here.
well_known_methods_aggregate! {
    Console(ConsoleMethod) on SystemType::Console,
    Object(ObjectMethod) on SystemType::Object,
    Type(TypeMethod) on SystemType::Type,
    String(StringMethod) on SystemType::String,
    Int32(Int32Method) on SystemType::Int32,
    Int64(Int64Method) on SystemType::Int64,
    UInt32(UInt32Method) on SystemType::UInt32,
    Byte(ByteMethod) on SystemType::Byte,
    SByte(SByteMethod) on SystemType::SByte,
    Int16(Int16Method) on SystemType::Int16,
    UInt16(UInt16Method) on SystemType::UInt16,
    UInt64(UInt64Method) on SystemType::UInt64,
    Double(DoubleMethod) on SystemType::Double,
    Single(SingleMethod) on SystemType::Single,
    Boolean(BooleanMethod) on SystemType::Boolean,
    Char(CharMethod) on SystemType::Char,
    Enum(EnumMethod) on SystemType::Enum,
    Stream(StreamMethod) on SystemIoType::Stream,
    MemoryStream(MemoryStreamMethod) on SystemIoType::MemoryStream,
    BitConverter(BitConverterMethod) on SystemType::BitConverter,
    StringBuilder(StringBuilderMethod) on SystemTextType::StringBuilder,
    AppendInterpolatedStringHandler(AppendInterpolatedStringHandlerMethod) on StringBuilderNestedType::AppendInterpolatedStringHandler,
    DefaultInterpolatedStringHandler(DefaultInterpolatedStringHandlerMethod) on SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler,
    IEnumerableT(IEnumerableTMethod) on SystemCollectionsGenericType::IEnumerable_1,
    IEnumeratorT(IEnumeratorTMethod) on SystemCollectionsGenericType::IEnumerator_1,
    ListT(ListTMethod) on SystemCollectionsGenericType::List_1,
    DictionaryT(DictionaryTMethod) on SystemCollectionsGenericType::Dictionary_2,
    ListEnumerator(ListEnumeratorMethod) on ListNestedType::Enumerator,
    HashSetT(HashSetTMethod) on SystemCollectionsGenericType::HashSet_1,
    QueueT(QueueTMethod) on SystemCollectionsGenericType::Queue_1,
    StackT(StackTMethod) on SystemCollectionsGenericType::Stack_1,
    Task(TaskMethod) on SystemThreadingTasksType::Task,
    TaskT(TaskTMethod) on SystemThreadingTasksType::Task_1,
    TaskCompletionSourceT(TaskCompletionSourceTMethod) on SystemThreadingTasksType::TaskCompletionSource_1,
    AsyncTaskMethodBuilder(AsyncTaskMethodBuilderMethod) on SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder,
    AsyncTaskMethodBuilderT(AsyncTaskMethodBuilderTMethod) on SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder_1,
    AsyncVoidMethodBuilder(AsyncVoidMethodBuilderMethod) on SystemRuntimeCompilerServicesType::AsyncVoidMethodBuilder,
    IAsyncStateMachine(IAsyncStateMachineMethod) on SystemRuntimeCompilerServicesType::IAsyncStateMachine,
    TaskAwaiter(TaskAwaiterMethod) on SystemRuntimeCompilerServicesType::TaskAwaiter,
    TaskAwaiterT(TaskAwaiterTMethod) on SystemRuntimeCompilerServicesType::TaskAwaiter_1,
    ConfiguredTaskAwaitable(ConfiguredTaskAwaitableMethod) on SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable,
    ConfiguredTaskAwaitableT(ConfiguredTaskAwaitableTMethod) on SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1,
    ConfiguredTaskAwaiter(ConfiguredTaskAwaiterMethod) on AwaitableNestedType::ConfiguredTaskAwaiter,
    ConfiguredTaskAwaiterT(ConfiguredTaskAwaiterTMethod) on AwaitableNestedType::ConfiguredTaskAwaiter_1,
    YieldAwaitable(YieldAwaitableMethod) on SystemRuntimeCompilerServicesType::YieldAwaitable,
    YieldAwaiter(YieldAwaiterMethod) on AwaitableNestedType::YieldAwaiter,
    Activator(ActivatorMethod) on SystemType::Activator,
    Delegate(DelegateMethod) on SystemType::Delegate,
    ArgIterator(ArgIteratorMethod) on SystemType::ArgIterator,
    Monitor(MonitorMethod) on SystemThreadingType::Monitor,
    Interlocked(InterlockedMethod) on SystemThreadingType::Interlocked,
    Thread(ThreadMethod) on SystemThreadingType::Thread,
    Volatile(VolatileMethod) on SystemThreadingType::Volatile,
    Encoding(EncodingMethod) on SystemTextType::Encoding,
    Math(MathMethod) on SystemType::Math,
    Decimal(DecimalMethod) on SystemType::Decimal,
    DateTime(DateTimeMethod) on SystemType::DateTime,
    TimeSpan(TimeSpanMethod) on SystemType::TimeSpan,
    Guid(GuidMethod) on SystemType::Guid,
    Convert(ConvertMethod) on SystemType::Convert,
    Environment(EnvironmentMethod) on SystemType::Environment,
    Gc(GcMethod) on SystemType::GC,
    GcHandle(GcHandleMethod) on SystemRuntimeInteropServicesType::GCHandle,
    Marshal(MarshalMethod) on SystemRuntimeInteropServicesType::Marshal,
    RuntimeInformation(RuntimeInformationMethod) on SystemRuntimeInteropServicesType::RuntimeInformation,
    OSPlatform(OSPlatformMethod) on SystemRuntimeInteropServicesType::OSPlatform,
    Array(ArrayMethod) on SystemType::Array,
    Enumerable(EnumerableMethod) on SystemLinqType::Enumerable,
    Exception(ExceptionMethod) on SystemType::Exception,
    ExceptionDispatchInfo(ExceptionDispatchInfoMethod) on SystemRuntimeExceptionServicesType::ExceptionDispatchInfo,
    SystemException(SystemExceptionMethod) on SystemType::SystemException,
    AggregateException(AggregateExceptionMethod) on SystemType::AggregateException,
    ArgumentException(ArgumentExceptionMethod) on SystemType::ArgumentException,
    ArgumentNullException(ArgumentNullExceptionMethod) on SystemType::ArgumentNullException,
    ArgumentOutOfRangeException(ArgumentOutOfRangeExceptionMethod) on SystemType::ArgumentOutOfRangeException,
    InvalidOperationException(InvalidOperationExceptionMethod) on SystemType::InvalidOperationException,
    NotSupportedException(NotSupportedExceptionMethod) on SystemType::NotSupportedException,
    NotImplementedException(NotImplementedExceptionMethod) on SystemType::NotImplementedException,
    FormatException(FormatExceptionMethod) on SystemType::FormatException,
    NullReferenceException(NullReferenceExceptionMethod) on SystemType::NullReferenceException,
    IndexOutOfRangeException(IndexOutOfRangeExceptionMethod) on SystemType::IndexOutOfRangeException,
    InvalidCastException(InvalidCastExceptionMethod) on SystemType::InvalidCastException,
    ArithmeticException(ArithmeticExceptionMethod) on SystemType::ArithmeticException,
    OverflowException(OverflowExceptionMethod) on SystemType::OverflowException,
    DivideByZeroException(DivideByZeroExceptionMethod) on SystemType::DivideByZeroException,
    TimeoutException(TimeoutExceptionMethod) on SystemType::TimeoutException,
    ObjectDisposedException(ObjectDisposedExceptionMethod) on SystemType::ObjectDisposedException,
    OperationCanceledException(OperationCanceledExceptionMethod) on SystemType::OperationCanceledException,
    TaskCanceledException(TaskCanceledExceptionMethod) on SystemThreadingTasksType::TaskCanceledException,
    KeyNotFoundException(KeyNotFoundExceptionMethod) on SystemCollectionsGenericType::KeyNotFoundException,
    IOException(IOExceptionMethod) on SystemIoType::IOException,
    FileNotFoundException(FileNotFoundExceptionMethod) on SystemIoType::FileNotFoundException,
    DirectoryNotFoundException(DirectoryNotFoundExceptionMethod) on SystemIoType::DirectoryNotFoundException,
    InvalidDataException(InvalidDataExceptionMethod) on SystemIoType::InvalidDataException,
    SwitchExpressionException(SwitchExpressionExceptionMethod) on SystemRuntimeCompilerServicesType::SwitchExpressionException,
    Assembly(AssemblyMethod) on SystemReflectionType::Assembly,
    MethodBase(MethodBaseMethod) on SystemReflectionType::MethodBase,
    MethodInfo(MethodInfoMethod) on SystemReflectionType::MethodInfo,
    ConstructorInfo(ConstructorInfoMethod) on SystemReflectionType::ConstructorInfo,
    FieldInfo(FieldInfoMethod) on SystemReflectionType::FieldInfo,
    ParameterInfo(ParameterInfoMethod) on SystemReflectionType::ParameterInfo,
    RuntimeFieldHandle(RuntimeFieldHandleMethod) on SystemType::RuntimeFieldHandle,
    RuntimeMethodHandle(RuntimeMethodHandleMethod) on SystemType::RuntimeMethodHandle,
    RuntimeTypeHandle(RuntimeTypeHandleMethod) on SystemType::RuntimeTypeHandle,
    RuntimeHelpers(RuntimeHelpersMethod) on SystemRuntimeCompilerServicesType::RuntimeHelpers,
    Buffer(BufferMethod) on SystemType::Buffer,
    BitOperations(BitOperationsMethod) on SystemNumericsType::BitOperations,
    Sha256(Sha256Method) on SystemSecurityCryptographyType::SHA256,
    Sha1(Sha1Method) on SystemSecurityCryptographyType::SHA1,
    Md5(Md5Method) on SystemSecurityCryptographyType::MD5,
    HashAlgorithm(HashAlgorithmMethod) on SystemSecurityCryptographyType::HashAlgorithm,
    DeflateStream(DeflateStreamMethod) on SystemIoCompressionType::DeflateStream,
    GZipStream(GZipStreamMethod) on SystemIoCompressionType::GZipStream,
    HashAlgorithmName(HashAlgorithmNameMethod) on SystemSecurityCryptographyType::HashAlgorithmName,
    RsaSignaturePadding(RsaSignaturePaddingMethod) on SystemSecurityCryptographyType::RSASignaturePadding,
    Rsa(RsaMethod) on SystemSecurityCryptographyType::RSA,
    Debugger(DebuggerMethod) on SystemDiagnosticsType::Debugger,
    StreamReader(StreamReaderMethod) on SystemIoType::StreamReader,
    File(FileMethod) on SystemIoType::File,
    AppDomain(AppDomainMethod) on SystemType::AppDomain,
    AssemblyName(AssemblyNameMethod) on SystemReflectionType::AssemblyName,
    MemberInfo(MemberInfoMethod) on SystemReflectionType::MemberInfo,
    ArrayList(ArrayListMethod) on SystemCollectionsType::ArrayList,
    IEnumerable(IEnumerableMethod) on SystemCollectionsType::IEnumerable,
    IEnumerator(IEnumeratorMethod) on SystemCollectionsType::IEnumerator,
    IDisposable(IDisposableMethod) on SystemType::IDisposable,
    DynamicMethod(DynamicMethodMethod) on SystemReflectionEmitType::DynamicMethod,
    DynamicILInfo(DynamicILInfoMethod) on SystemReflectionEmitType::DynamicILInfo,
    TypeInitializationException(TypeInitializationExceptionMethod) on SystemType::TypeInitializationException,
    ThreadStaticAttribute(ThreadStaticAttributeMethod) on SystemType::ThreadStaticAttribute,
}

impl WellKnownMethod {
    /// The call kind to invoke this method with when none is given explicitly:
    /// a constructor → [`Ctor`](crate::dotnet::il::CallKind::Ctor) (`newobj`;
    /// a `base(...)` call names its kind itself); a static method →
    /// [`Static`](crate::dotnet::il::CallKind::Static); an
    /// instance method → [`Instance`](crate::dotnet::il::CallKind::Instance)
    /// (a plain `call`) when its declaring type is a value type — `callvirt` is
    /// illegal on a value-type receiver — else
    /// [`Virtual`](crate::dotnet::il::CallKind::Virtual) (`callvirt`).
    pub fn default_call_kind(self) -> crate::dotnet::il::CallKind {
        use crate::dotnet::entries::well_known::TypeName;
        use crate::dotnet::il::CallKind;
        if self.method_name() == ".ctor" {
            CallKind::Ctor
        } else if self.is_instance() {
            if self.declaring().is_value_type() {
                CallKind::Instance
            } else {
                CallKind::Virtual
            }
        } else {
            CallKind::Static
        }
    }
}

#[cfg(test)]
mod tests;
