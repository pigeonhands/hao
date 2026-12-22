//! The async method builders (`AsyncTaskMethodBuilder`, its `<T>` and
//! `AsyncVoidMethodBuilder`): an async method's stub calls `Start`, which
//! runs the state machine's `MoveNext` up to its first await that isn't
//! done; `AwaitOnCompleted` parks the machine on that task, and `SetResult`
//! or `SetException` completes the method's task, resuming whatever awaits
//! it.
//!
//! A builder is held as the task it builds: `Create` makes it, and a
//! `default` builder (`null`) makes it when first needed.

use std::rc::Rc;

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::SystemType;

use crate::intrinsics::{Intrinsic, IntrinsicCall, Invoked, Thrown};
use crate::value::{Boxed, BoxedType, Object, Value};
use crate::RuntimeType;

use super::super::{deref, exceptions, write_ref};
use super::task::{complete, wait_on, Continuation, TaskState, TaskStatus};

/// The builder member called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BuilderMember {
    Create,
    Start,
    SetStateMachine,
    AwaitOnCompleted,
    SetResult,
    SetException,
    Task,
}

/// Which builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BuilderKind {
    /// `AsyncTaskMethodBuilder` or `AsyncTaskMethodBuilder<T>`.
    Task,
    /// `AsyncVoidMethodBuilder`: no task to hand out; an exception escapes.
    Void,
}

/// The state machine `value` (what a pointer to it reads) as `MoveNext`
/// takes it: a struct by a pointer into a box sharing its fields, as .NET
/// boxes the machine when it first suspends; a class as itself.
fn machine_handle(value: Value) -> Option<Value> {
    match value {
        Value::Object(object) if object.borrow().is_value_type() => {
            let ty = BoxedType::ValueType(TypeDefOrRef::TypeDef(object.borrow().ty.clone()));
            Some(Value::BoxRef(Rc::new(Boxed {
                ty,
                value: Value::Object(object),
            })))
        }
        handle @ (Value::Object(_) | Value::BoxRef(_)) => Some(handle),
        _ => None,
    }
}

/// The struct or object a machine handle reaches.
fn machine_object(handle: &Value) -> Option<Object> {
    match handle {
        Value::Object(object) => Some(object.clone()),
        Value::BoxRef(boxed) => match &boxed.value {
            Value::Object(object) => Some(object.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Runs the state machine's `MoveNext`.
pub(super) fn move_next(call: &mut IntrinsicCall<'_>, handle: Value) -> Invoked {
    let Some(object) = machine_object(&handle) else {
        return Invoked::Unevaluable;
    };
    let (def, type_args, is_struct) = {
        let object = object.borrow();
        (
            object.ty.clone(),
            object.type_args.clone(),
            object.is_value_type(),
        )
    };
    let definition = TypeDefOrRef::TypeDef(def.clone());
    let machine_type = if type_args.is_empty() {
        RuntimeType::of_token(&definition)
    } else {
        let generic = if is_struct {
            TypeSig::ValueType(definition)
        } else {
            TypeSig::Class(definition)
        };
        RuntimeType::of(TypeSig::GenericInst {
            generic: Box::new(generic),
            args: type_args,
        })
    };
    let Some(machine_type) = machine_type else {
        return Invoked::Unevaluable;
    };
    // `MoveNext`, or its explicit implementation of the interface's.
    let method = def
        .get()
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            !m.is_static()
                && m.signature.params.is_empty()
                && (m.name == "MoveNext" || m.name.ends_with(".MoveNext"))
        })
        .cloned();
    let Some(method) = method else {
        return Invoked::Unevaluable;
    };
    call.call_method(machine_type.method_token(method), Some(handle), &[])
}

fn throw(exception: SystemType) -> Intrinsic {
    Intrinsic::Threw(Thrown::new(exceptions::runtime(exception)))
}

/// A builder member, with the call's arguments (the builder's address
/// first, for an instance member).
pub(super) fn call(
    kind: BuilderKind,
    member: BuilderMember,
    call: &mut IntrinsicCall<'_>,
) -> Intrinsic {
    let args = call.pop_args();
    if member == BuilderMember::Create {
        return Intrinsic::Value(TaskState::pending());
    }
    let address = args.first().cloned().unwrap_or(Value::Unknown);
    let builder = deref(call.emu, address.clone());
    // A `default` builder makes its task the first time a member needs one,
    // and keeps it in the builder through its address.
    let needs_task = matches!(
        member,
        BuilderMember::AwaitOnCompleted
            | BuilderMember::SetResult
            | BuilderMember::SetException
            | BuilderMember::Task
    );
    let builder = if needs_task && matches!(builder, Value::Null) {
        let task = TaskState::pending();
        if write_ref(call.emu, &address, task.clone()).is_none() {
            return Intrinsic::Unevaluable;
        }
        task
    } else {
        builder
    };
    let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Unknown);
    match member {
        BuilderMember::Create => unreachable!("answered above"),
        BuilderMember::Start => {
            let machine = deref(call.emu, arg(1));
            let Some(handle) = machine_handle(machine) else {
                return Intrinsic::Unevaluable;
            };
            match move_next(call, handle) {
                Invoked::Value(_) | Invoked::Void => Intrinsic::Applied,
                Invoked::Threw(thrown) => Intrinsic::Threw(thrown),
                Invoked::NoOverride | Invoked::Unevaluable => Intrinsic::Unevaluable,
            }
        }
        // The machine is already shared wherever it is reached from.
        BuilderMember::SetStateMachine => match arg(1) {
            Value::Null => throw(SystemType::ArgumentNullException),
            _ => Intrinsic::Applied,
        },
        BuilderMember::AwaitOnCompleted => {
            let awaited = deref(call.emu, arg(1));
            let machine = deref(call.emu, arg(2));
            let Some(handle) = machine_handle(machine) else {
                return Intrinsic::Unevaluable;
            };
            if super::task::status_of(&awaited).is_none() {
                // An awaiter the VM doesn't model: what it waits on is unknown.
                return Intrinsic::Unevaluable;
            }
            wait_on(call, &awaited, Continuation::StateMachine(handle))
        }
        BuilderMember::SetResult => {
            let result = if args.len() > 1 {
                arg(1)
            } else {
                Value::Unknown
            };
            finish(
                call,
                &builder,
                TaskStatus::RanToCompletion,
                result,
                Value::Null,
            )
        }
        BuilderMember::SetException => {
            let exception = arg(1);
            if matches!(exception, Value::Null) {
                return throw(SystemType::ArgumentNullException);
            }
            if kind == BuilderKind::Void {
                // An async void method's exception has no task to go to.
                return Intrinsic::Threw(Thrown::new(exception));
            }
            // An `OperationCanceledException` cancels the task rather than
            // faulting it, and is kept for `await` to rethrow.
            let status = match exceptions::is_cancellation(&exception) {
                Some(true) => TaskStatus::Canceled,
                Some(false) => TaskStatus::Faulted,
                None => return Intrinsic::Unevaluable,
            };
            finish(call, &builder, status, Value::Unknown, exception)
        }
        BuilderMember::Task => match super::task::status_of(&builder) {
            Some(_) => Intrinsic::Value(builder),
            None => Intrinsic::Value(Value::Unknown),
        },
    }
}

/// Completes the builder's task; completing it twice throws.
fn finish(
    call: &mut IntrinsicCall<'_>,
    builder: &Value,
    status: TaskStatus,
    result: Value,
    exception: Value,
) -> Intrinsic {
    match complete(call, builder, status, result, exception) {
        Ok(true) => Intrinsic::Applied,
        Ok(false) => throw(SystemType::InvalidOperationException),
        Err(stopped) => stopped,
    }
}
