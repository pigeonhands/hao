//! Tasks and async methods. A task is a [`TaskState`](task::TaskState); the
//! structs that wrap one (the builders, awaiters and awaitables) are held as
//! the task, and `default` as `null`.
//!
//! An async method runs as .NET runs it with no synchronization context:
//! `Start` runs its state machine up to the first await that isn't done, and
//! completing a task resumes what awaits it, inline. A task that waits on
//! time (`Task.Delay(n > 0)`) or the scheduler (`Task.Yield()`) never
//! completes in a run, so a method awaiting one returns its unfinished task
//! and the run goes on; blocking on such a task (`Result`, `Wait`,
//! `GetResult`) stops the run.
//!
//! Not modeled, so their calls take the generic fallback: `ValueTask`,
//! `WhenAll`/`WhenAny`, `ContinueWith`, `Task.Run` and `Task.Factory`.

mod awaiter;
mod builder;
mod completion_source;
mod task;

use hao::dotnet::entries::TypeDefOrRef;
use hao::prelude::well_known::{
    AsyncTaskMethodBuilderMethod as Ab, AsyncTaskMethodBuilderTMethod as AbT,
    AsyncVoidMethodBuilderMethod as Avb, AwaitableNestedType, ConfiguredTaskAwaitableMethod,
    ConfiguredTaskAwaitableTMethod, ConfiguredTaskAwaiterMethod as Cta,
    ConfiguredTaskAwaiterTMethod as CtaT, SystemRuntimeCompilerServicesType as Rcs,
    TaskAwaiterMethod as Ta, TaskAwaiterTMethod as TaT, TaskCompletionSourceTMethod, WellKnown,
    WellKnownMethod, YieldAwaitableMethod, YieldAwaiterMethod as Ya,
};

use crate::intrinsics::{Intrinsic, IntrinsicCall};
use crate::value::Value;

use awaiter::AwaiterMember as A;
use builder::{BuilderKind, BuilderMember as B};

/// Whether `ty` is a struct that wraps one task, whose `default` is `null`.
pub(crate) fn wraps_task(ty: &TypeDefOrRef) -> bool {
    matches!(
        ty.well_known(),
        Some(
            WellKnown::SystemRuntimeCompilerServices(
                Rcs::AsyncTaskMethodBuilder
                    | Rcs::AsyncTaskMethodBuilder_1
                    | Rcs::AsyncVoidMethodBuilder
                    | Rcs::TaskAwaiter
                    | Rcs::TaskAwaiter_1
                    | Rcs::ConfiguredTaskAwaitable
                    | Rcs::ConfiguredTaskAwaitable_1
                    | Rcs::YieldAwaitable
            ) | WellKnown::AwaitableNested(
                AwaitableNestedType::ConfiguredTaskAwaiter
                    | AwaitableNestedType::ConfiguredTaskAwaiter_1
                    | AwaitableNestedType::YieldAwaiter
            )
        )
    )
}

fn builder_member(kind: BuilderKind, member: B, call: &mut IntrinsicCall<'_>) -> Option<Intrinsic> {
    Some(builder::call(kind, member, call))
}

/// A task, builder, awaiter or `TaskCompletionSource` member; `None` for any
/// other method.
pub(crate) fn call(method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    let (task_kind, void_kind) = (BuilderKind::Task, BuilderKind::Void);
    let awaiter = |member, call: &mut IntrinsicCall<'_>| Some(awaiter::call(member, call));
    match method {
        W::Task(m) => Some(task::task_member(m, call)),
        W::TaskT(m) => Some(task::task_t_member(m, call)),
        W::TaskCompletionSourceT(TaskCompletionSourceTMethod::Ctor) => None,
        W::TaskCompletionSourceT(m) => Some(completion_source::call(m, call)),
        W::AsyncTaskMethodBuilder(m) => builder_member(
            task_kind,
            match m {
                Ab::Create => B::Create,
                Ab::Start => B::Start,
                Ab::SetStateMachine => B::SetStateMachine,
                Ab::AwaitOnCompleted | Ab::AwaitUnsafeOnCompleted => B::AwaitOnCompleted,
                Ab::SetResult => B::SetResult,
                Ab::SetException => B::SetException,
                Ab::get_Task => B::Task,
            },
            call,
        ),
        W::AsyncTaskMethodBuilderT(m) => builder_member(
            task_kind,
            match m {
                AbT::Create => B::Create,
                AbT::Start => B::Start,
                AbT::SetStateMachine => B::SetStateMachine,
                AbT::AwaitOnCompleted | AbT::AwaitUnsafeOnCompleted => B::AwaitOnCompleted,
                AbT::SetResult => B::SetResult,
                AbT::SetException => B::SetException,
                AbT::get_Task => B::Task,
            },
            call,
        ),
        W::AsyncVoidMethodBuilder(m) => builder_member(
            void_kind,
            match m {
                Avb::Create => B::Create,
                Avb::Start => B::Start,
                Avb::SetStateMachine => B::SetStateMachine,
                Avb::AwaitOnCompleted | Avb::AwaitUnsafeOnCompleted => B::AwaitOnCompleted,
                Avb::SetResult => B::SetResult,
                Avb::SetException => B::SetException,
            },
            call,
        ),
        W::TaskAwaiter(m) => awaiter(
            match m {
                Ta::get_IsCompleted => A::IsCompleted,
                Ta::GetResult => A::GetResult { returns: false },
                Ta::OnCompleted | Ta::UnsafeOnCompleted => A::OnCompleted,
            },
            call,
        ),
        W::TaskAwaiterT(m) => awaiter(
            match m {
                TaT::get_IsCompleted => A::IsCompleted,
                TaT::GetResult => A::GetResult { returns: true },
                TaT::OnCompleted | TaT::UnsafeOnCompleted => A::OnCompleted,
            },
            call,
        ),
        W::ConfiguredTaskAwaiter(m) => awaiter(
            match m {
                Cta::get_IsCompleted => A::IsCompleted,
                Cta::GetResult => A::GetResult { returns: false },
                Cta::OnCompleted | Cta::UnsafeOnCompleted => A::OnCompleted,
            },
            call,
        ),
        W::ConfiguredTaskAwaiterT(m) => awaiter(
            match m {
                CtaT::get_IsCompleted => A::IsCompleted,
                CtaT::GetResult => A::GetResult { returns: true },
                CtaT::OnCompleted | CtaT::UnsafeOnCompleted => A::OnCompleted,
            },
            call,
        ),
        W::YieldAwaiter(m) => awaiter(
            match m {
                Ya::get_IsCompleted => A::IsCompleted,
                Ya::GetResult => A::GetResult { returns: false },
                Ya::OnCompleted | Ya::UnsafeOnCompleted => A::OnCompleted,
            },
            call,
        ),
        W::ConfiguredTaskAwaitable(ConfiguredTaskAwaitableMethod::GetAwaiter)
        | W::ConfiguredTaskAwaitableT(ConfiguredTaskAwaitableTMethod::GetAwaiter)
        | W::YieldAwaitable(YieldAwaitableMethod::GetAwaiter) => awaiter(A::GetAwaiter, call),
        // The interface's members reach an in-module state machine by
        // virtual dispatch before any intrinsic.
        W::IAsyncStateMachine(_) => None,
        _ => None,
    }
}

/// `new TaskCompletionSource<T>()`; `None` for another constructor.
pub(crate) fn construct(method: WellKnownMethod) -> Option<Value> {
    match method {
        WellKnownMethod::TaskCompletionSourceT(TaskCompletionSourceTMethod::Ctor) => {
            Some(completion_source::construct())
        }
        _ => None,
    }
}
