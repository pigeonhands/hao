//! `System.DateTime` and `System.TimeSpan`, held as [`BclValue`]s.
//!
//! Every member is a pure function of its receiver and arguments, so an
//! argument that isn't known gives a result that isn't known, and the run goes
//! on. A constructor works both ways C# calls one: `newobj` pushes the value,
//! and `call .ctor` on an address (`ldloca`) stores it there. The clock is the
//! handler's [`EnvProvider`](crate::EnvProvider).

use hao::prelude::well_known::SystemType;

use crate::emul::Emulator;
use crate::intrinsics::{Intrinsic, Thrown};
use crate::value::{FloatWidth, Value};
use crate::BclValue;

use super::super::{exceptions, pop_deref, write_ref};

mod calendar;
pub(super) mod date_time;
mod format;
pub(super) mod time_span;

/// What a member computes: its result, or the BCL exception it throws.
type Outcome = Result<Value, SystemType>;

/// How a member is called: its parameter count (not counting `this`),
/// whether it has a receiver, and whether it is a constructor run by `newobj`
/// or on an address.
struct Shape {
    params: usize,
    instance: bool,
    constructor: bool,
    newobj: bool,
}

/// Pops a member's receiver and arguments, evaluates it with `eval`, and
/// answers: the value pushed, stored through the constructor's address, or
/// thrown. An `Unknown` among the inputs gives an `Unknown` result without
/// calling `eval`; `eval` answers `None` for inputs of the wrong kind.
fn run(
    emu: &mut Emulator,
    shape: Shape,
    eval: impl FnOnce(Option<&Value>, &[Value]) -> Option<Outcome>,
) -> Option<Intrinsic> {
    let args = emu.pop_many(shape.params);
    let (receiver, address) = match (shape.constructor, shape.instance) {
        (true, _) if shape.newobj => (None, None),
        (true, _) => (None, Some(emu.pop())),
        (false, true) => (Some(pop_deref(emu)), None),
        (false, false) => (None, None),
    };
    let unknown = args
        .iter()
        .chain(receiver.as_ref())
        .any(|value| matches!(value, Value::Unknown));
    let outcome = if unknown {
        Ok(Value::Unknown)
    } else {
        eval(receiver.as_ref(), &args)?
    };
    match outcome {
        Err(exception) => Some(Intrinsic::Threw(Thrown::new(exceptions::runtime(
            exception,
        )))),
        Ok(value) => match address {
            Some(address) => {
                write_ref(emu, &address, value)?;
                Some(Intrinsic::Applied)
            }
            None => Some(Intrinsic::Value(value)),
        },
    }
}

/// A `DateTime` argument.
fn date(value: &Value) -> Option<u64> {
    match value {
        Value::Bcl(BclValue::DateTime(data)) => Some(*data),
        _ => None,
    }
}

/// A `TimeSpan` argument.
fn span(value: &Value) -> Option<i64> {
    match value {
        Value::Bcl(BclValue::TimeSpan(ticks)) => Some(*ticks),
        _ => None,
    }
}

/// A `double` argument.
fn double(value: &Value) -> Option<f64> {
    match value {
        Value::F64(number, _) => Some(*number),
        _ => None,
    }
}

/// A `string` argument: `Some(None)` for `null`.
fn string(value: &Value) -> Option<Option<&str>> {
    match value {
        Value::Str(text) => Some(Some(text)),
        Value::Null => Some(None),
        _ => None,
    }
}

fn boolean(value: bool) -> Outcome {
    Ok(Value::I32(value.into()))
}

fn double_value(value: f64) -> Outcome {
    Ok(Value::F64(value, FloatWidth::R8))
}

/// `-1`, `0` or `1`, as `Compare` answers.
fn ordering(left: i64, right: i64) -> Outcome {
    Ok(Value::I32(left.cmp(&right) as i32))
}

/// The hash .NET gives a 64-bit tick count.
fn hash(ticks: i64) -> Outcome {
    Ok(Value::I32((ticks as i32) ^ ((ticks >> 32) as i32)))
}

/// `CompareTo(object)`: `null` sorts first; another type throws.
fn compare_to_object(own: i64, other: &Value, ticks: impl Fn(&Value) -> Option<i64>) -> Outcome {
    match other {
        Value::Null => Ok(Value::I32(1)),
        Value::Boxed(boxed) => match ticks(&boxed.value) {
            Some(theirs) => ordering(own, theirs),
            None => Err(SystemType::ArgumentException),
        },
        _ => Err(SystemType::ArgumentException),
    }
}

/// `Equals(object)`: equal only to a box of the same struct and value.
fn equals_object(
    own: i64,
    other: &Value,
    ticks: impl Fn(&Value) -> Option<i64>,
) -> Option<Outcome> {
    Some(match other {
        Value::Null => boolean(false),
        Value::Boxed(boxed) => boolean(ticks(&boxed.value) == Some(own)),
        // An object of another type isn't equal; one not modeled can't say.
        Value::Object(_) | Value::Str(_) | Value::Array(_) | Value::Native(_) => boolean(false),
        _ => return None,
    })
}

/// A formatted string: unknown where it depends on the culture.
fn formatted(text: Result<String, format::NotFormatted>) -> Outcome {
    match text {
        Ok(text) => Ok(Value::Str(text)),
        Err(format::NotFormatted::Culture) => Ok(Value::Unknown),
        Err(format::NotFormatted::Invalid) => Err(SystemType::FormatException),
    }
}

/// The text `ToString()` gives a boxed or passed `value`, where it doesn't
/// depend on the culture: a `TimeSpan`'s constant format. A `DateTime`'s
/// depends on the culture: `None`.
pub(crate) fn render(value: &BclValue) -> Option<String> {
    match value {
        BclValue::TimeSpan(ticks) => format::time_span(*ticks, None).ok(),
        BclValue::DateTime(_) => None,
    }
}
