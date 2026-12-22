//! The awaiters and awaitables (`TaskAwaiter`, `ConfiguredTaskAwaitable` and
//! its awaiter, `YieldAwaitable` and its awaiter), each held as the task it
//! wraps: `IsCompleted` asks the task, and `GetResult` gives its result or
//! rethrows its exception.

use hao::prelude::well_known::{SystemThreadingTasksType, SystemType};

use crate::intrinsics::{Intrinsic, IntrinsicCall, Thrown};
use crate::value::Value;

use super::super::{deref, exceptions};
use super::task::{outcome_of, status_of, wait_on, Continuation, Outcome, TaskStatus};

/// The awaiter or awaitable member called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AwaiterMember {
    /// An awaitable's `GetAwaiter`.
    GetAwaiter,
    IsCompleted,
    /// `GetResult`; `returns` for an awaiter of a `Task<T>`.
    GetResult {
        returns: bool,
    },
    /// `OnCompleted` and `UnsafeOnCompleted`.
    OnCompleted,
}

/// An awaiter or awaitable member, with the call's arguments (its address
/// first).
pub(super) fn call(member: AwaiterMember, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    let args = call.pop_args();
    let task = deref(call.emu, args.first().cloned().unwrap_or(Value::Unknown));
    // A `default` awaiter wraps no task.
    if matches!(task, Value::Null) {
        return Intrinsic::Threw(Thrown::new(exceptions::runtime(
            SystemType::NullReferenceException,
        )));
    }
    let Some(status) = status_of(&task) else {
        return Intrinsic::Value(Value::Unknown);
    };
    match member {
        AwaiterMember::GetAwaiter => Intrinsic::Value(task),
        AwaiterMember::IsCompleted => {
            Intrinsic::Value(Value::I32((status != TaskStatus::Pending).into()))
        }
        AwaiterMember::GetResult { returns } => match outcome_of(&task) {
            Some(Outcome::Result(result)) if returns => Intrinsic::Value(result),
            Some(Outcome::Result(_)) => Intrinsic::Applied,
            // The task's own exception, not wrapped.
            Some(Outcome::Faulted(exception)) => Intrinsic::Threw(Thrown::new(exception)),
            // A task canceled by no exception of its own throws a new
            // `TaskCanceledException`.
            Some(Outcome::Canceled(Value::Null)) => {
                Intrinsic::Threw(Thrown::new(exceptions::with_message(
                    SystemThreadingTasksType::TaskCanceledException,
                    "A task was canceled.",
                )))
            }
            // An async method canceled by an `OperationCanceledException`
            // rethrows that same exception.
            Some(Outcome::Canceled(exception)) => Intrinsic::Threw(Thrown::new(exception)),
            // Blocking on a task that isn't done would wait forever: the run
            // stops.
            Some(Outcome::Pending) | None => Intrinsic::Unevaluable,
        },
        AwaiterMember::OnCompleted => {
            let action = args.get(1).cloned().unwrap_or(Value::Unknown);
            if matches!(action, Value::Null) {
                return Intrinsic::Threw(Thrown::new(exceptions::runtime(
                    SystemType::ArgumentNullException,
                )));
            }
            wait_on(call, &task, Continuation::Action(action))
        }
    }
}
