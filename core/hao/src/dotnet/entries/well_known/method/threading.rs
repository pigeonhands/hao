//! Threads, locks and tasks: `Task`, `Task<T>`, `Monitor`, `Interlocked`,
//! `Thread` and `Volatile`.

use super::super::{
    SystemRuntimeCompilerServicesType, SystemThreadingTasksType, SystemThreadingType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingTasksType::Task, member_of = WellKnownMethod::Task)]
pub enum TaskMethod {
    #[sig(instance "Wait" () -> void)]
    Wait,
    #[sig(instance "GetAwaiter" () -> { SystemRuntimeCompilerServicesType::TaskAwaiter })]
    GetAwaiter,
    #[sig(instance "ConfigureAwait" (bool) -> { SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable })]
    ConfigureAwait,
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "get_IsCompletedSuccessfully" () -> bool)]
    get_IsCompletedSuccessfully,
    #[sig(instance "get_IsFaulted" () -> bool)]
    get_IsFaulted,
    #[sig(instance "get_IsCanceled" () -> bool)]
    get_IsCanceled,
    #[sig(instance "get_Status" () -> { SystemThreadingTasksType::TaskStatus })]
    get_Status,
    #[sig(instance "get_Exception" () -> { SystemType::AggregateException })]
    get_Exception,
    #[sig(static "get_CompletedTask" () -> { SystemThreadingTasksType::Task })]
    get_CompletedTask,
    #[sig(static <TResult> "FromResult" ((generic TResult)) -> (inst { SystemThreadingTasksType::Task_1 } (generic TResult)))]
    FromResult,
    #[sig(static "FromException" ({ SystemType::Exception }) -> { SystemThreadingTasksType::Task })]
    FromException,
    #[sig(static "FromCanceled" ({ SystemThreadingType::CancellationToken }) -> { SystemThreadingTasksType::Task })]
    FromCanceled,
    #[sig(static "Delay" (i32) -> { SystemThreadingTasksType::Task })]
    Delay,
    #[sig(static "Delay" ({ SystemType::TimeSpan }) -> { SystemThreadingTasksType::Task })]
    DelayTimeSpan,
    #[sig(static "Yield" () -> { SystemRuntimeCompilerServicesType::YieldAwaitable })]
    Yield,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingTasksType::Task_1, member_of = WellKnownMethod::TaskT, type_generics(T))]
pub enum TaskTMethod {
    #[sig(instance "get_Result" () -> (typegeneric T))]
    GetResult,
    #[sig(instance "GetAwaiter" () -> (inst { SystemRuntimeCompilerServicesType::TaskAwaiter_1 } (typegeneric T)))]
    GetAwaiter,
    #[sig(instance "ConfigureAwait" (bool) -> (inst { SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1 } (typegeneric T)))]
    ConfigureAwait,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Monitor, member_of = WellKnownMethod::Monitor)]
pub enum MonitorMethod {
    #[sig(static "Enter" (object) -> void)]
    Enter,
    #[sig(static "Exit" (object) -> void)]
    Exit,
    #[sig(static "Enter" (object, (byref bool)) -> void)]
    EnterTaken,
    #[sig(static "TryEnter" (object) -> bool)]
    TryEnter,
    #[sig(static "IsEntered" (object) -> bool)]
    IsEntered,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Interlocked, member_of = WellKnownMethod::Interlocked)]
pub enum InterlockedMethod {
    #[sig(static "Increment" ((byref i32)) -> i32)]
    Increment,
    #[sig(static "Increment" ((byref i64)) -> i64)]
    IncrementI64,
    #[sig(static "Decrement" ((byref i32)) -> i32)]
    Decrement,
    #[sig(static "Decrement" ((byref i64)) -> i64)]
    DecrementI64,
    #[sig(static "Add" ((byref i32), i32) -> i32)]
    Add,
    #[sig(static "Add" ((byref i64), i64) -> i64)]
    AddI64,
    #[sig(static "Exchange" ((byref i32), i32) -> i32)]
    Exchange,
    #[sig(static "Exchange" ((byref i64), i64) -> i64)]
    ExchangeI64,
    #[sig(static "Exchange" ((byref object), object) -> object)]
    ExchangeObject,
    #[sig(static <T> "Exchange" ((byref (generic T)), (generic T)) -> (generic T))]
    ExchangeT,
    #[sig(static "CompareExchange" ((byref i32), i32, i32) -> i32)]
    CompareExchange,
    #[sig(static "CompareExchange" ((byref i64), i64, i64) -> i64)]
    CompareExchangeI64,
    #[sig(static "CompareExchange" ((byref object), object, object) -> object)]
    CompareExchangeObject,
    #[sig(static <T> "CompareExchange" ((byref (generic T)), (generic T), (generic T)) -> (generic T))]
    CompareExchangeT,
    #[sig(static "Read" ((byref i64)) -> i64)]
    Read,
    #[sig(static "MemoryBarrier" () -> void)]
    MemoryBarrier,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Thread, member_of = WellKnownMethod::Thread)]
pub enum ThreadMethod {
    #[sig(static "MemoryBarrier" () -> void)]
    MemoryBarrier,
    #[sig(static "Sleep" (i32) -> void)]
    Sleep,
    #[sig(static "SpinWait" (i32) -> void)]
    SpinWait,
    #[sig(static "Yield" () -> bool)]
    Yield,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingType::Volatile, member_of = WellKnownMethod::Volatile)]
pub enum VolatileMethod {
    #[sig(static "Read" ((byref i32)) -> i32)]
    Read,
    #[sig(static "Read" ((byref i64)) -> i64)]
    ReadI64,
    #[sig(static <T> "Read" ((byref (generic T))) -> (generic T))]
    ReadT,
    #[sig(static "Write" ((byref i32), i32) -> void)]
    Write,
    #[sig(static "Write" ((byref i64), i64) -> void)]
    WriteI64,
    #[sig(static <T> "Write" ((byref (generic T)), (generic T)) -> void)]
    WriteT,
}
