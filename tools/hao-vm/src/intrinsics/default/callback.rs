//! Running the delegates a modeled method was handed (a `Where` predicate, a
//! `Sort` comparison), for the intrinsics that take them.

use crate::intrinsics::{Intrinsic, IntrinsicCall, Invoked, Thrown};
use crate::value::Value;

/// Why a modeled method stopped before its result: a delegate threw, or a
/// value it needed isn't known.
pub(super) enum Stop {
    /// The exception leaves the call.
    Threw(Thrown),
    /// The run can't go on.
    Unevaluable,
}

impl From<Stop> for Intrinsic {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Threw(thrown) => Intrinsic::Threw(thrown),
            Stop::Unevaluable => Intrinsic::Unevaluable,
        }
    }
}

/// `Unevaluable` for a missing value.
pub(super) fn known<T>(value: Option<T>) -> Result<T, Stop> {
    value.ok_or(Stop::Unevaluable)
}

/// The value a `Func` delegate returns for `args`.
pub(super) fn function(
    call: &mut IntrinsicCall<'_>,
    delegate: &Value,
    args: &[Value],
) -> Result<Value, Stop> {
    match call.invoke_delegate(delegate, args) {
        Invoked::Value(value) => Ok(value),
        Invoked::Threw(thrown) => Err(Stop::Threw(thrown)),
        // A `Func` returns a value; a delegate without one isn't one.
        Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => Err(Stop::Unevaluable),
    }
}

/// Whether a predicate (`Func<T, bool>`, `Predicate<T>`) holds for `item`.
pub(super) fn holds(
    call: &mut IntrinsicCall<'_>,
    predicate: &Value,
    item: &Value,
) -> Result<bool, Stop> {
    let answer = function(call, predicate, std::slice::from_ref(item))?;
    Ok(known(answer.as_i32())? != 0)
}

/// An exception the modeled method throws itself (`First` on an empty
/// sequence), leaving it as one from a callback would.
pub(super) fn throw(exception: Value) -> Stop {
    Stop::Threw(Thrown {
        exception,
        pending: Vec::new(),
    })
}
