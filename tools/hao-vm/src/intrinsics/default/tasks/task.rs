//! A `Task`'s state, how it completes, and the members of `Task` and
//! `Task<T>`.

use hao::prelude::well_known::{SystemType, TaskMethod, TaskTMethod};

use crate::intrinsics::{Intrinsic, IntrinsicCall, Invoked, Thrown};
use crate::value::{Native, NativeObject, Value};

use super::super::{deref, exceptions};

/// Where a task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskStatus {
    /// Not finished. A task that waits on time (`Task.Delay`) or the
    /// scheduler (`Task.Yield`) never finishes in a run, which has neither.
    Pending,
    /// Finished with a result.
    RanToCompletion,
    /// Finished with an exception.
    Faulted,
    /// Canceled.
    Canceled,
}

impl TaskStatus {
    /// `Task.Status`: `WaitingForActivation` for a pending task (what an
    /// async method's and a `TaskCompletionSource`'s task report).
    fn number(self) -> i32 {
        match self {
            TaskStatus::Pending => 1,
            TaskStatus::RanToCompletion => 5,
            TaskStatus::Canceled => 6,
            TaskStatus::Faulted => 7,
        }
    }
}

/// What runs when a task completes.
#[derive(Debug, Clone)]
pub(crate) enum Continuation {
    /// An async method's state machine, resumed by its `MoveNext`: a
    /// pointer into its box for a struct, the object for a class.
    StateMachine(Value),
    /// An `Action` given to an awaiter's `OnCompleted`.
    Action(Value),
}

/// A `Task` or `Task<T>`; the builders, awaiters and awaitables that wrap
/// one are held as the task itself.
#[derive(Debug)]
pub(crate) struct TaskState {
    pub(crate) status: TaskStatus,
    /// A `Task<T>`'s result.
    pub(crate) result: Value,
    /// A faulted task's exception object.
    pub(crate) exception: Value,
    pub(crate) continuations: Vec<Continuation>,
}

impl NativeObject for TaskState {
    fn type_name(&self) -> &'static str {
        "Task"
    }
}

impl TaskState {
    fn with(status: TaskStatus, result: Value, exception: Value) -> Value {
        Value::Native(Native::new(TaskState {
            status,
            result,
            exception,
            continuations: Vec::new(),
        }))
    }

    /// A task not finished yet.
    pub(crate) fn pending() -> Value {
        Self::with(TaskStatus::Pending, Value::Unknown, Value::Null)
    }

    /// A task finished with `result`.
    pub(crate) fn completed(result: Value) -> Value {
        Self::with(TaskStatus::RanToCompletion, result, Value::Null)
    }

    /// A task finished with `exception`.
    pub(crate) fn faulted(exception: Value) -> Value {
        Self::with(TaskStatus::Faulted, Value::Unknown, exception)
    }

    /// A canceled task.
    pub(crate) fn canceled() -> Value {
        Self::with(TaskStatus::Canceled, Value::Unknown, Value::Null)
    }
}

/// The status of the task `value` is (or wraps).
pub(crate) fn status_of(value: &Value) -> Option<TaskStatus> {
    value.with_native(|task: &TaskState| task.status)
}

/// How a task ended, as a `Task.Result`, `Wait` or awaiter's `GetResult`
/// sees it.
pub(crate) enum Outcome {
    Result(Value),
    Faulted(Value),
    /// Canceled, with the `OperationCanceledException` that canceled it, or
    /// `Null` when none did (`SetCanceled`, `FromCanceled`).
    Canceled(Value),
    Pending,
}

pub(crate) fn outcome_of(value: &Value) -> Option<Outcome> {
    value.with_native(|task: &TaskState| match task.status {
        TaskStatus::Pending => Outcome::Pending,
        TaskStatus::RanToCompletion => Outcome::Result(task.result.clone()),
        TaskStatus::Faulted => Outcome::Faulted(task.exception.clone()),
        TaskStatus::Canceled => Outcome::Canceled(task.exception.clone()),
    })
}

/// Completes `task` with `status`, then runs what was waiting on it, in the
/// order it started waiting, as .NET runs continuations inline when there is
/// no synchronization context. `Ok(false)` when it had already completed.
pub(crate) fn complete(
    call: &mut IntrinsicCall<'_>,
    task: &Value,
    status: TaskStatus,
    result: Value,
    exception: Value,
) -> Result<bool, Intrinsic> {
    let continuations = task.with_native_mut(|state: &mut TaskState| {
        if state.status != TaskStatus::Pending {
            return None;
        }
        state.status = status;
        state.result = result;
        state.exception = exception;
        Some(std::mem::take(&mut state.continuations))
    });
    let Some(Some(continuations)) = continuations else {
        return match continuations {
            Some(None) => Ok(false),
            _ => Err(Intrinsic::Unevaluable),
        };
    };
    for continuation in continuations {
        resume(call, continuation)?;
    }
    Ok(true)
}

/// Runs `continuation` now.
pub(crate) fn resume(
    call: &mut IntrinsicCall<'_>,
    continuation: Continuation,
) -> Result<(), Intrinsic> {
    let invoked = match continuation {
        Continuation::StateMachine(machine) => super::builder::move_next(call, machine),
        Continuation::Action(action) => call.invoke_delegate(&action, &[]),
    };
    match invoked {
        Invoked::Value(_) | Invoked::Void => Ok(()),
        Invoked::Threw(thrown) => Err(Intrinsic::Threw(thrown)),
        Invoked::NoOverride | Invoked::Unevaluable => Err(Intrinsic::Unevaluable),
    }
}

/// Adds `continuation` to `task`'s, or runs it now when `task` already
/// completed.
pub(crate) fn wait_on(
    call: &mut IntrinsicCall<'_>,
    task: &Value,
    continuation: Continuation,
) -> Intrinsic {
    let waiting = task.with_native_mut(|state: &mut TaskState| {
        if state.status == TaskStatus::Pending {
            state.continuations.push(continuation.clone());
            true
        } else {
            false
        }
    });
    match waiting {
        Some(true) => Intrinsic::Applied,
        Some(false) => match resume(call, continuation) {
            Ok(()) => Intrinsic::Applied,
            Err(stopped) => stopped,
        },
        None => Intrinsic::Unevaluable,
    }
}

fn throw(exception: SystemType) -> Intrinsic {
    Intrinsic::Threw(Thrown::new(exceptions::runtime(exception)))
}

/// A blocking read of the task: `Task<T>.Result` (`returns`) or `Wait()`.
/// A fault comes wrapped in an `AggregateException`, and a task that isn't
/// done yet would block forever: the run stops.
fn block_on(task: &Value, returns: bool) -> Intrinsic {
    match outcome_of(task) {
        Some(Outcome::Result(result)) if returns => Intrinsic::Value(result),
        Some(Outcome::Result(_)) => Intrinsic::Applied,
        Some(Outcome::Faulted(_) | Outcome::Canceled(_)) => throw(SystemType::AggregateException),
        Some(Outcome::Pending) | None => Intrinsic::Unevaluable,
    }
}

/// `Task.Delay(milliseconds)`: done at once for 0, never in a run for more
/// or for `-1` (infinite).
fn delay(milliseconds: Option<i64>) -> Intrinsic {
    match milliseconds {
        Some(0) => Intrinsic::Value(TaskState::completed(Value::Unknown)),
        Some(n) if n > 0 || n == -1 => Intrinsic::Value(TaskState::pending()),
        Some(_) => throw(SystemType::ArgumentOutOfRangeException),
        None => Intrinsic::Value(Value::Unknown),
    }
}

/// A member of `Task`.
pub(super) fn task_member(method: TaskMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    use TaskMethod as T;
    let mut args = call.pop_args();
    match method {
        T::get_CompletedTask => return Intrinsic::Value(TaskState::completed(Value::Unknown)),
        T::FromResult => {
            return Intrinsic::Value(TaskState::completed(args.pop().unwrap_or(Value::Unknown)))
        }
        T::FromException => {
            return match args.pop() {
                Some(Value::Null) => throw(SystemType::ArgumentNullException),
                Some(exception) => Intrinsic::Value(TaskState::faulted(exception)),
                None => Intrinsic::Unevaluable,
            };
        }
        T::FromCanceled => return Intrinsic::Value(TaskState::canceled()),
        T::Delay => {
            let milliseconds = args.pop().and_then(|ms| ms.as_i32()).map(i64::from);
            return delay(milliseconds);
        }
        T::DelayTimeSpan => {
            let ticks = match args.pop() {
                Some(Value::Bcl(crate::BclValue::TimeSpan(ticks))) => Some(ticks),
                _ => None,
            };
            // A negative span other than -1 ms throws; less than 1 ms is 0.
            return delay(ticks.map(|ticks| ticks / 10_000));
        }
        // `Task.Yield()`'s awaitable never completes in a run: the method
        // suspends there.
        T::Yield => return Intrinsic::Value(TaskState::pending()),
        _ => {}
    }
    let task = deref(call.emu, args.first().cloned().unwrap_or(Value::Unknown));
    if matches!(task, Value::Null) {
        return throw(SystemType::NullReferenceException);
    }
    let Some(status) = status_of(&task) else {
        return Intrinsic::Value(Value::Unknown);
    };
    let flag = |value: bool| Intrinsic::Value(Value::I32(value.into()));
    match method {
        // The awaiter and the configured awaitable wrap the task.
        T::GetAwaiter | T::ConfigureAwait => Intrinsic::Value(task),
        T::get_IsCompleted => flag(status != TaskStatus::Pending),
        T::get_IsCompletedSuccessfully => flag(status == TaskStatus::RanToCompletion),
        T::get_IsFaulted => flag(status == TaskStatus::Faulted),
        T::get_IsCanceled => flag(status == TaskStatus::Canceled),
        T::get_Status => Intrinsic::Value(Value::I32(status.number())),
        // A faulted task's exceptions, wrapped.
        T::get_Exception => Intrinsic::Value(match status {
            TaskStatus::Faulted => exceptions::runtime(SystemType::AggregateException),
            TaskStatus::Pending | TaskStatus::RanToCompletion | TaskStatus::Canceled => Value::Null,
        }),
        T::Wait => block_on(&task, false),
        T::get_CompletedTask
        | T::FromResult
        | T::FromException
        | T::FromCanceled
        | T::Delay
        | T::DelayTimeSpan
        | T::Yield => unreachable!("answered before the receiver"),
    }
}

/// A member of `Task<T>`.
pub(super) fn task_t_member(method: TaskTMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    let args = call.pop_args();
    let task = deref(call.emu, args.first().cloned().unwrap_or(Value::Unknown));
    if matches!(task, Value::Null) {
        return throw(SystemType::NullReferenceException);
    }
    if status_of(&task).is_none() {
        return Intrinsic::Value(Value::Unknown);
    }
    match method {
        TaskTMethod::GetAwaiter | TaskTMethod::ConfigureAwait => Intrinsic::Value(task),
        TaskTMethod::GetResult => block_on(&task, true),
    }
}
