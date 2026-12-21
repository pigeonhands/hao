//! The runtime's own machinery that game code reaches through compiler output:
//! `Activator`, multicast `Delegate`s (every C# event), and the task types an
//! `async` method is compiled to (its builder, the awaiters `await` uses, and
//! `TaskCompletionSource`). Folded into [`WellKnownMethod`] like the other
//! groups.

use super::super::{
    AwaitableNestedType, SystemReflectionType, SystemRuntimeCompilerServicesType,
    SystemThreadingTasksType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

/// `System.Activator`: making an instance of a type known only at run time.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Activator, member_of = WellKnownMethod::Activator)]
pub enum ActivatorMethod {
    #[sig(static "CreateInstance" ({ SystemType::Type }) -> object)]
    CreateInstanceType,
    #[sig(static <T> "CreateInstance" () -> (generic T))]
    CreateInstanceT,
}

/// `System.Delegate`: combining and removing the methods of a multicast
/// delegate, as an event's `add`/`remove` accessors do, and inspecting one.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Delegate, member_of = WellKnownMethod::Delegate)]
pub enum DelegateMethod {
    #[sig(static "Combine" ({ SystemType::Delegate }, { SystemType::Delegate }) -> { SystemType::Delegate })]
    Combine,
    #[sig(static "Combine" ([{ SystemType::Delegate }]) -> { SystemType::Delegate })]
    CombineMany,
    #[sig(static "Remove" ({ SystemType::Delegate }, { SystemType::Delegate }) -> { SystemType::Delegate })]
    Remove,
    #[sig(static "RemoveAll" ({ SystemType::Delegate }, { SystemType::Delegate }) -> { SystemType::Delegate })]
    RemoveAll,
    #[sig(static "op_Equality" ({ SystemType::Delegate }, { SystemType::Delegate }) -> bool)]
    op_Equality,
    #[sig(static "op_Inequality" ({ SystemType::Delegate }, { SystemType::Delegate }) -> bool)]
    op_Inequality,
    #[sig(virtual "Equals" (object) -> bool)]
    Equals,
    #[sig(virtual "GetInvocationList" () -> [{ SystemType::Delegate }])]
    GetInvocationList,
    #[sig(instance "get_Target" () -> object)]
    get_Target,
    #[sig(instance "get_Method" () -> { SystemReflectionType::MethodInfo })]
    get_Method,
}

/// `System.Runtime.CompilerServices.IAsyncStateMachine`: what an `async`
/// method's compiled state machine implements.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::IAsyncStateMachine, member_of = WellKnownMethod::IAsyncStateMachine)]
pub enum IAsyncStateMachineMethod {
    #[sig(virtual "MoveNext" () -> void)]
    MoveNext,
    #[sig(virtual "SetStateMachine" ({ SystemRuntimeCompilerServicesType::IAsyncStateMachine }) -> void)]
    SetStateMachine,
}

/// `AsyncTaskMethodBuilder`: the builder of an `async Task` method.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder, member_of = WellKnownMethod::AsyncTaskMethodBuilder)]
pub enum AsyncTaskMethodBuilderMethod {
    #[sig(static "Create" () -> { SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder })]
    Create,
    #[sig(instance <TStateMachine> "Start" ((byref (generic TStateMachine))) -> void)]
    Start,
    #[sig(instance "SetStateMachine" ({ SystemRuntimeCompilerServicesType::IAsyncStateMachine }) -> void)]
    SetStateMachine,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitOnCompleted,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitUnsafeOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitUnsafeOnCompleted,
    #[sig(instance "SetResult" () -> void)]
    SetResult,
    #[sig(instance "SetException" ({ SystemType::Exception }) -> void)]
    SetException,
    #[sig(instance "get_Task" () -> { SystemThreadingTasksType::Task })]
    get_Task,
}

/// `AsyncTaskMethodBuilder<TResult>`: the builder of an `async Task<TResult>`
/// method.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder_1, member_of = WellKnownMethod::AsyncTaskMethodBuilderT, type_generics(TResult))]
pub enum AsyncTaskMethodBuilderTMethod {
    #[sig(static "Create" () -> (inst { SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder_1 } (typegeneric TResult)))]
    Create,
    #[sig(instance <TStateMachine> "Start" ((byref (generic TStateMachine))) -> void)]
    Start,
    #[sig(instance "SetStateMachine" ({ SystemRuntimeCompilerServicesType::IAsyncStateMachine }) -> void)]
    SetStateMachine,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitOnCompleted,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitUnsafeOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitUnsafeOnCompleted,
    #[sig(instance "SetResult" ((typegeneric TResult)) -> void)]
    SetResult,
    #[sig(instance "SetException" ({ SystemType::Exception }) -> void)]
    SetException,
    #[sig(instance "get_Task" () -> (inst { SystemThreadingTasksType::Task_1 } (typegeneric TResult)))]
    get_Task,
}

/// `AsyncVoidMethodBuilder`: the builder of an `async void` method.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::AsyncVoidMethodBuilder, member_of = WellKnownMethod::AsyncVoidMethodBuilder)]
pub enum AsyncVoidMethodBuilderMethod {
    #[sig(static "Create" () -> { SystemRuntimeCompilerServicesType::AsyncVoidMethodBuilder })]
    Create,
    #[sig(instance <TStateMachine> "Start" ((byref (generic TStateMachine))) -> void)]
    Start,
    #[sig(instance "SetStateMachine" ({ SystemRuntimeCompilerServicesType::IAsyncStateMachine }) -> void)]
    SetStateMachine,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitOnCompleted,
    #[sig(instance <TAwaiter, TStateMachine> "AwaitUnsafeOnCompleted" ((byref (generic TAwaiter)), (byref (generic TStateMachine))) -> void)]
    AwaitUnsafeOnCompleted,
    #[sig(instance "SetResult" () -> void)]
    SetResult,
    #[sig(instance "SetException" ({ SystemType::Exception }) -> void)]
    SetException,
}

/// `TaskAwaiter`: what `await` on a `Task` uses.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::TaskAwaiter, member_of = WellKnownMethod::TaskAwaiter)]
pub enum TaskAwaiterMethod {
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "GetResult" () -> void)]
    GetResult,
    #[sig(instance "OnCompleted" ({ SystemType::Action }) -> void)]
    OnCompleted,
    #[sig(instance "UnsafeOnCompleted" ({ SystemType::Action }) -> void)]
    UnsafeOnCompleted,
}

/// `TaskAwaiter<TResult>`: what `await` on a `Task<TResult>` uses.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::TaskAwaiter_1, member_of = WellKnownMethod::TaskAwaiterT, type_generics(TResult))]
pub enum TaskAwaiterTMethod {
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "GetResult" () -> (typegeneric TResult))]
    GetResult,
    #[sig(instance "OnCompleted" ({ SystemType::Action }) -> void)]
    OnCompleted,
    #[sig(instance "UnsafeOnCompleted" ({ SystemType::Action }) -> void)]
    UnsafeOnCompleted,
}

/// `ConfiguredTaskAwaitable`: what `Task.ConfigureAwait` returns.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable, member_of = WellKnownMethod::ConfiguredTaskAwaitable)]
pub enum ConfiguredTaskAwaitableMethod {
    #[sig(instance "GetAwaiter" () -> { AwaitableNestedType::ConfiguredTaskAwaiter })]
    GetAwaiter,
}

/// `ConfiguredTaskAwaitable<TResult>`: what `Task<TResult>.ConfigureAwait`
/// returns.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::ConfiguredTaskAwaitable_1, member_of = WellKnownMethod::ConfiguredTaskAwaitableT, type_generics(TResult))]
pub enum ConfiguredTaskAwaitableTMethod {
    #[sig(instance "GetAwaiter" () -> (inst { AwaitableNestedType::ConfiguredTaskAwaiter_1 } (typegeneric TResult)))]
    GetAwaiter,
}

/// `ConfiguredTaskAwaitable.ConfiguredTaskAwaiter`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = AwaitableNestedType::ConfiguredTaskAwaiter, member_of = WellKnownMethod::ConfiguredTaskAwaiter)]
pub enum ConfiguredTaskAwaiterMethod {
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "GetResult" () -> void)]
    GetResult,
    #[sig(instance "OnCompleted" ({ SystemType::Action }) -> void)]
    OnCompleted,
    #[sig(instance "UnsafeOnCompleted" ({ SystemType::Action }) -> void)]
    UnsafeOnCompleted,
}

/// `ConfiguredTaskAwaitable<TResult>.ConfiguredTaskAwaiter`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = AwaitableNestedType::ConfiguredTaskAwaiter_1, member_of = WellKnownMethod::ConfiguredTaskAwaiterT, type_generics(TResult))]
pub enum ConfiguredTaskAwaiterTMethod {
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "GetResult" () -> (typegeneric TResult))]
    GetResult,
    #[sig(instance "OnCompleted" ({ SystemType::Action }) -> void)]
    OnCompleted,
    #[sig(instance "UnsafeOnCompleted" ({ SystemType::Action }) -> void)]
    UnsafeOnCompleted,
}

/// `YieldAwaitable`: what `Task.Yield()` returns.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::YieldAwaitable, member_of = WellKnownMethod::YieldAwaitable)]
pub enum YieldAwaitableMethod {
    #[sig(instance "GetAwaiter" () -> { AwaitableNestedType::YieldAwaiter })]
    GetAwaiter,
}

/// `YieldAwaitable.YieldAwaiter`: never complete when first asked.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = AwaitableNestedType::YieldAwaiter, member_of = WellKnownMethod::YieldAwaiter)]
pub enum YieldAwaiterMethod {
    #[sig(instance "get_IsCompleted" () -> bool)]
    get_IsCompleted,
    #[sig(instance "GetResult" () -> void)]
    GetResult,
    #[sig(instance "OnCompleted" ({ SystemType::Action }) -> void)]
    OnCompleted,
    #[sig(instance "UnsafeOnCompleted" ({ SystemType::Action }) -> void)]
    UnsafeOnCompleted,
}

/// `TaskCompletionSource<TResult>`: a task that code completes by hand.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemThreadingTasksType::TaskCompletionSource_1, member_of = WellKnownMethod::TaskCompletionSourceT, type_generics(TResult))]
pub enum TaskCompletionSourceTMethod {
    #[sig(ctor ".ctor" () -> void)]
    Ctor,
    #[sig(instance "get_Task" () -> (inst { SystemThreadingTasksType::Task_1 } (typegeneric TResult)))]
    get_Task,
    #[sig(instance "SetResult" ((typegeneric TResult)) -> void)]
    SetResult,
    #[sig(instance "TrySetResult" ((typegeneric TResult)) -> bool)]
    TrySetResult,
    #[sig(instance "SetException" ({ SystemType::Exception }) -> void)]
    SetException,
    #[sig(instance "TrySetException" ({ SystemType::Exception }) -> bool)]
    TrySetException,
    #[sig(instance "SetCanceled" () -> void)]
    SetCanceled,
    #[sig(instance "TrySetCanceled" () -> bool)]
    TrySetCanceled,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::{TaskMethod, TaskTMethod, TypeMethod};
    use crate::dotnet::signature::TypeSig;
    use crate::prelude::*;

    fn round_trip(methods: impl IntoIterator<Item = WellKnownMethod>) {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for method in methods {
            let token = module.import_well_known_method(method).unwrap();
            assert_eq!(token.well_known_method(), Some(method), "{method:?}");
        }
    }

    /// `method` imported as real IL calls it: on `type_args`' instance of its
    /// type, and instantiated with `method_args`.
    fn instantiated(
        method: impl Into<WellKnownMethod>,
        type_args: &[TypeSig],
        method_args: &[TypeSig],
    ) {
        let method = method.into();
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let token = module
            .import_well_known_method_generic(method, type_args, method_args)
            .unwrap();
        assert_eq!(token.well_known_method(), Some(method), "{method:?}");
    }

    #[test]
    fn type_activator_and_delegate_members_recognize() {
        use TypeMethod as T;
        round_trip(
            [
                T::op_Equality,
                T::EqualsType,
                T::EqualsObject,
                T::GetIsEnum,
                T::GetGenericArguments,
                T::IsAssignableFrom,
                T::IsInstanceOfType,
                T::MakeGenericType,
                T::GetTypeHandle,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                ActivatorMethod::CreateInstanceType,
                ActivatorMethod::CreateInstanceT,
            ]
            .map(WellKnownMethod::from),
        );
        use DelegateMethod as D;
        round_trip(
            [
                D::Combine,
                D::CombineMany,
                D::Remove,
                D::RemoveAll,
                D::op_Equality,
                D::GetInvocationList,
                D::get_Target,
            ]
            .map(WellKnownMethod::from),
        );
        instantiated(ActivatorMethod::CreateInstanceT, &[], &[TypeSig::INT32]);
    }

    #[test]
    fn task_members_recognize() {
        use TaskMethod as T;
        round_trip(
            [
                T::Wait,
                T::GetAwaiter,
                T::ConfigureAwait,
                T::get_CompletedTask,
                T::FromResult,
                T::Delay,
                T::DelayTimeSpan,
                T::Yield,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                TaskTMethod::GetResult,
                TaskTMethod::GetAwaiter,
                TaskTMethod::ConfigureAwait,
            ]
            .map(WellKnownMethod::from),
        );
        instantiated(T::FromResult, &[], &[TypeSig::INT32]);
        instantiated(TaskTMethod::GetAwaiter, &[TypeSig::STRING], &[]);
        use TaskCompletionSourceTMethod as S;
        round_trip(
            [
                S::Ctor,
                S::get_Task,
                S::SetResult,
                S::TrySetException,
                S::SetCanceled,
            ]
            .map(WellKnownMethod::from),
        );
        instantiated(S::SetResult, &[TypeSig::BOOL], &[]);
    }

    #[test]
    fn async_builders_recognize_their_generic_members() {
        use AsyncTaskMethodBuilderMethod as B;
        round_trip(
            [
                B::Create,
                B::Start,
                B::SetStateMachine,
                B::AwaitOnCompleted,
                B::AwaitUnsafeOnCompleted,
                B::SetResult,
                B::SetException,
                B::get_Task,
            ]
            .map(WellKnownMethod::from),
        );
        use AsyncTaskMethodBuilderTMethod as BT;
        round_trip([BT::Create, BT::Start, BT::SetResult, BT::get_Task].map(WellKnownMethod::from));
        use AsyncVoidMethodBuilderMethod as V;
        round_trip([V::Create, V::Start, V::SetException].map(WellKnownMethod::from));
        round_trip(
            [
                IAsyncStateMachineMethod::MoveNext,
                IAsyncStateMachineMethod::SetStateMachine,
            ]
            .map(WellKnownMethod::from),
        );
        // Start<TStateMachine> and AwaitUnsafeOnCompleted<TAwaiter, TStateMachine>
        // as the compiler calls them, and on AsyncTaskMethodBuilder<int>.
        instantiated(B::Start, &[], &[TypeSig::OBJECT]);
        instantiated(
            B::AwaitUnsafeOnCompleted,
            &[],
            &[TypeSig::OBJECT, TypeSig::OBJECT],
        );
        instantiated(
            BT::AwaitUnsafeOnCompleted,
            &[TypeSig::INT32],
            &[TypeSig::OBJECT, TypeSig::OBJECT],
        );
        instantiated(BT::SetResult, &[TypeSig::INT32], &[]);
    }

    #[test]
    fn awaiters_recognize_including_nested_ones() {
        round_trip(
            [
                TaskAwaiterMethod::get_IsCompleted,
                TaskAwaiterMethod::GetResult,
            ]
            .map(WellKnownMethod::from),
        );
        round_trip(
            [
                TaskAwaiterTMethod::get_IsCompleted,
                TaskAwaiterTMethod::GetResult,
            ]
            .map(WellKnownMethod::from),
        );
        instantiated(TaskAwaiterTMethod::GetResult, &[TypeSig::INT32], &[]);
        round_trip([
            WellKnownMethod::from(ConfiguredTaskAwaitableMethod::GetAwaiter),
            ConfiguredTaskAwaitableTMethod::GetAwaiter.into(),
            ConfiguredTaskAwaiterMethod::GetResult.into(),
            ConfiguredTaskAwaiterTMethod::GetResult.into(),
            YieldAwaitableMethod::GetAwaiter.into(),
            YieldAwaiterMethod::get_IsCompleted.into(),
        ]);
        instantiated(
            ConfiguredTaskAwaiterTMethod::GetResult,
            &[TypeSig::INT32],
            &[],
        );
    }
}
