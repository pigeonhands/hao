//! `System.Threading`, `System.Threading.Tasks` and
//! `System.Threading.Tasks.Sources`.

use super::super::WellKnownNamespace;
use crate::TypeRegistry;

/// Well-known types in the `System.Threading.Tasks` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemThreadingTasks, module = SystemRuntime)]
pub enum SystemThreadingTasksType {
    TaskCanceledException,
    TaskCompletionSource,
    #[registry(name = "TaskCompletionSource`1")]
    TaskCompletionSource_1,
    TaskScheduler,
    #[registry(module = SystemThreadingTasksParallel)]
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
    #[registry(module = SystemThreadingThread)]
    Thread,
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    CancellationToken,
    #[registry(module = SystemRuntime)]
    CancellationTokenSource,
    SemaphoreSlim,
    ManualResetEventSlim,
    ManualResetEvent,
    AutoResetEvent,
    Mutex,
    Volatile,
    #[registry(module = SystemRuntime)]
    WaitHandle,
    #[registry(module = SystemThreadingThreadPool)]
    ThreadPool,
    SynchronizationContext,
    #[registry(module = SystemThreadingThread)]
    ThreadStart,
    #[registry(module = SystemThreadingThread)]
    ParameterizedThreadStart,
    ReaderWriterLockSlim,
    EventWaitHandle,
}

/// Well-known types in the `System.Threading.Tasks.Sources` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemThreadingTasksSources, module = SystemRuntime)]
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
