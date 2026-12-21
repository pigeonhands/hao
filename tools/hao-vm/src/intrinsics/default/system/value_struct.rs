//! Members of the BCL structs held by value ([`BclValue`]): `Decimal`,
//! `DateTime`, `TimeSpan`.
//!
//! Every member is a pure function of its receiver and arguments, so an
//! argument that isn't known gives a result that isn't known, and the run goes
//! on. A constructor works both ways C# calls one: `newobj` pushes the value,
//! and `call .ctor` on an address (`ldloca`) stores it there.

use hao::prelude::well_known::SystemType;

use crate::emul::Emulator;
use crate::intrinsics::{Intrinsic, Thrown};
use crate::value::{FloatWidth, Value};
use crate::BclValue;

use super::super::{exceptions, pop_deref, write_ref};

/// What a member computes: its result, or the BCL exception it throws.
pub(super) type Outcome = Result<Value, SystemType>;

/// How a member is called: its parameter count (not counting `this`),
/// whether it has a receiver, and whether it is a constructor run by `newobj`
/// or on an address.
pub(super) struct Shape {
    pub(super) params: usize,
    pub(super) instance: bool,
    pub(super) constructor: bool,
    pub(super) newobj: bool,
}

/// Pops a member's receiver and arguments, evaluates it with `eval`, and
/// answers: the value pushed, stored through the constructor's address, or
/// thrown. An `Unknown` among the inputs gives an `Unknown` result without
/// calling `eval`; `eval` answers `None` for inputs of the wrong kind.
pub(super) fn run(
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

/// A `double` argument.
pub(super) fn double(value: &Value) -> Option<f64> {
    match value {
        Value::F64(number, _) => Some(*number),
        _ => None,
    }
}

/// A `string` argument: `Some(None)` for `null`.
pub(super) fn string(value: &Value) -> Option<Option<String>> {
    match value {
        Value::Str(text) => Some(Some(text.to_string()?)),
        Value::Null => Some(None),
        _ => None,
    }
}

pub(super) fn boolean(value: bool) -> Outcome {
    Ok(Value::I32(value.into()))
}

pub(super) fn double_value(value: f64) -> Outcome {
    Ok(Value::F64(value, FloatWidth::R8))
}

/// The text `ToString()` gives a boxed or passed `value`, where it doesn't
/// depend on the culture: a `decimal`'s digits and a `TimeSpan`'s constant
/// format. A `DateTime`'s depends on the culture: `None`.
pub(crate) fn render(value: &BclValue) -> Option<String> {
    match value {
        BclValue::Decimal(number) => Some(super::decimal::to_string(number)),
        BclValue::TimeSpan(ticks) => Some(super::time::render_time_span(*ticks)),
        BclValue::Guid(bytes) => Some(super::guid::render(bytes)),
        BclValue::DateTime(_) => None,
    }
}
