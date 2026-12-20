//! `TaskCompletionSource<T>`: a task completed by hand. Completing it runs
//! what awaits it at once, as .NET does with no synchronization context.

use hao::prelude::well_known::{SystemType, TaskCompletionSourceTMethod};

use crate::intrinsics::{Intrinsic, IntrinsicCall, Thrown};
use crate::value::{Native, NativeObject, Value};

use super::super::exceptions;
use super::task::{complete, TaskState, TaskStatus};

/// A `TaskCompletionSource<T>`: the task it completes.
#[derive(Debug)]
pub(crate) struct CompletionSource {
    task: Value,
}

impl NativeObject for CompletionSource {
    fn type_name(&self) -> &'static str {
        "TaskCompletionSource"
    }
}

/// `new TaskCompletionSource<T>()`.
pub(super) fn construct() -> Value {
    Value::Native(Native::new(CompletionSource {
        task: TaskState::pending(),
    }))
}

fn throw(exception: SystemType) -> Intrinsic {
    Intrinsic::Threw(Thrown::new(exceptions::runtime(exception)))
}

/// A member of `TaskCompletionSource<T>`.
pub(super) fn call(method: TaskCompletionSourceTMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    use TaskCompletionSourceTMethod as M;
    let args = call.pop_args();
    let source = args.first().cloned().unwrap_or(Value::Unknown);
    let Some(task) = source.with_native(|s: &CompletionSource| s.task.clone()) else {
        return match source {
            Value::Null => throw(SystemType::NullReferenceException),
            _ => Intrinsic::Value(Value::Unknown),
        };
    };
    let arg = args.get(1).cloned().unwrap_or(Value::Unknown);
    let (status, result, exception, tries) = match method {
        M::Ctor => return Intrinsic::Unevaluable,
        M::get_Task => return Intrinsic::Value(task),
        M::SetResult => (TaskStatus::RanToCompletion, arg, Value::Null, false),
        M::TrySetResult => (TaskStatus::RanToCompletion, arg, Value::Null, true),
        M::SetException | M::TrySetException => {
            if matches!(arg, Value::Null) {
                return throw(SystemType::ArgumentNullException);
            }
            (
                TaskStatus::Faulted,
                Value::Unknown,
                arg,
                method == M::TrySetException,
            )
        }
        M::SetCanceled => (TaskStatus::Canceled, Value::Unknown, Value::Null, false),
        M::TrySetCanceled => (TaskStatus::Canceled, Value::Unknown, Value::Null, true),
    };
    match complete(call, &task, status, result, exception) {
        Ok(done) if tries => Intrinsic::Value(Value::I32(done.into())),
        Ok(true) => Intrinsic::Applied,
        // Completing it a second time.
        Ok(false) => throw(SystemType::InvalidOperationException),
        Err(stopped) => stopped,
    }
}
