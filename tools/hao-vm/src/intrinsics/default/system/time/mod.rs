//! `System.DateTime` and `System.TimeSpan`, held as [`BclValue`]s (see
//! [`value_struct`](super::value_struct)). The clock is the handler's
//! [`EnvProvider`](crate::EnvProvider).

use hao::prelude::well_known::SystemType;

use crate::value::Value;
use crate::BclValue;

use super::value_struct::{boolean, Outcome};

mod calendar;
pub(super) mod date_time;
mod format;
pub(super) mod time_span;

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
        Ok(text) => Ok(Value::Str(text.into())),
        Err(format::NotFormatted::Culture) => Ok(Value::Unknown),
        Err(format::NotFormatted::Invalid) => Err(SystemType::FormatException),
    }
}

/// The text a `TimeSpan`'s `ToString()` gives: its constant format.
pub(super) fn render_time_span(ticks: i64) -> String {
    format::time_span(ticks, None).unwrap_or_default()
}
