//! `System.TimeSpan`: a signed count of 100 ns ticks.

use hao::prelude::well_known::{SystemType, TimeSpanMethod};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;
use crate::BclValue;

use super::super::value_struct::{boolean, double, double_value, run, string, Outcome, Shape};
use super::calendar::{
    TICKS_PER_DAY, TICKS_PER_HOUR, TICKS_PER_MILLISECOND, TICKS_PER_MINUTE, TICKS_PER_SECOND,
};
use super::{compare_to_object, equals_object, format, formatted, hash, ordering, span};

const OUT_OF_RANGE: SystemType = SystemType::ArgumentOutOfRangeException;
const OVERFLOW: SystemType = SystemType::OverflowException;

pub(super) fn value(ticks: i64) -> Value {
    Value::Bcl(BclValue::TimeSpan(ticks))
}

/// A tick count that must fit, else `exception`.
fn fits(ticks: Option<i128>, exception: SystemType) -> Outcome {
    ticks
        .and_then(|ticks| i64::try_from(ticks).ok())
        .map(value)
        .ok_or(exception)
}

/// `count` units of `ticks_per_unit` ticks (`FromDays(int)`, …).
fn units(count: i64, ticks_per_unit: i64) -> Outcome {
    fits(
        i128::from(count).checked_mul(i128::from(ticks_per_unit)),
        OUT_OF_RANGE,
    )
}

/// A tick count computed as a `double` (`FromSeconds(1.5)`, `span * 2.5`):
/// truncated, and too large a count overflows.
fn from_double_ticks(ticks: f64) -> Outcome {
    if ticks.is_nan() || ticks > i64::MAX as f64 || ticks < i64::MIN as f64 {
        return Err(OVERFLOW);
    }
    Ok(value(ticks as i64))
}

/// `value` units of `ticks_per_unit` ticks (`FromDays(double)`, …).
fn interval(count: f64, ticks_per_unit: i64) -> Outcome {
    if count.is_nan() {
        return Err(SystemType::ArgumentException);
    }
    from_double_ticks(count * ticks_per_unit as f64)
}

/// The span the components add up to, counted in microseconds as .NET does.
fn from_parts(days: i64, hours: i64, minutes: i64, seconds: i64, milliseconds: i64) -> Outcome {
    let microseconds = (((i128::from(days) * 24 + i128::from(hours)) * 60 + i128::from(minutes))
        * 60
        + i128::from(seconds))
        * 1_000_000
        + i128::from(milliseconds) * 1000;
    let limit = i128::from(i64::MAX / 10);
    if !(-limit - 1..=limit).contains(&microseconds) {
        return Err(OUT_OF_RANGE);
    }
    Ok(value(microseconds as i64 * 10))
}

/// A `TimeSpan` member; `newobj` says a constructor runs as `newobj`.
pub(in super::super) fn call(
    method: TimeSpanMethod,
    emu: &mut Emulator,
    newobj: bool,
) -> Option<Intrinsic> {
    use TimeSpanMethod as M;
    let shape = Shape {
        params: method.param_count() as usize,
        instance: method.is_instance(),
        constructor: method.method_name() == ".ctor",
        newobj,
    };
    run(emu, shape, |this, args| {
        let this = this.map(span);
        let own = || this.flatten();
        let int = |index: usize| args.get(index)?.as_i64();
        let arg_span = |index: usize| span(args.get(index)?);
        Some(match method {
            M::CtorTicks | M::FromTicks => Ok(value(int(0)?)),
            M::CtorHms => {
                let seconds = int(0)? * 3600 + int(1)? * 60 + int(2)?;
                if seconds.checked_mul(TICKS_PER_SECOND).is_none() {
                    Err(OUT_OF_RANGE)
                } else {
                    Ok(value(seconds * TICKS_PER_SECOND))
                }
            }
            M::CtorDhms => from_parts(int(0)?, int(1)?, int(2)?, int(3)?, 0),
            M::CtorDhmsMilliseconds => from_parts(int(0)?, int(1)?, int(2)?, int(3)?, int(4)?),

            M::FromDays => interval(double(args.first()?)?, TICKS_PER_DAY),
            M::FromHours => interval(double(args.first()?)?, TICKS_PER_HOUR),
            M::FromMinutes => interval(double(args.first()?)?, TICKS_PER_MINUTE),
            M::FromSeconds => interval(double(args.first()?)?, TICKS_PER_SECOND),
            M::FromMilliseconds => interval(double(args.first()?)?, TICKS_PER_MILLISECOND),
            M::FromDaysInt => units(int(0)?, TICKS_PER_DAY),
            M::FromHoursInt => units(int(0)?, TICKS_PER_HOUR),
            M::FromMinutesInt => units(int(0)?, TICKS_PER_MINUTE),
            M::FromSecondsInt => units(int(0)?, TICKS_PER_SECOND),
            M::FromMillisecondsInt => {
                let microseconds = i128::from(int(0)?) * 1000 + i128::from(int(1)?);
                let limit = i128::from(i64::MAX / 10);
                if !(-limit - 1..=limit).contains(&microseconds) {
                    Err(OUT_OF_RANGE)
                } else {
                    Ok(value(microseconds as i64 * 10))
                }
            }

            M::get_Days => Ok(Value::I32((own()? / TICKS_PER_DAY) as i32)),
            M::get_Hours => Ok(Value::I32((own()? / TICKS_PER_HOUR % 24) as i32)),
            M::get_Minutes => Ok(Value::I32((own()? / TICKS_PER_MINUTE % 60) as i32)),
            M::get_Seconds => Ok(Value::I32((own()? / TICKS_PER_SECOND % 60) as i32)),
            M::get_Milliseconds => Ok(Value::I32((own()? / TICKS_PER_MILLISECOND % 1000) as i32)),
            M::get_Ticks => Ok(Value::I64(own()?)),
            M::get_TotalDays => double_value(own()? as f64 / TICKS_PER_DAY as f64),
            M::get_TotalHours => double_value(own()? as f64 / TICKS_PER_HOUR as f64),
            M::get_TotalMinutes => double_value(own()? as f64 / TICKS_PER_MINUTE as f64),
            M::get_TotalSeconds => double_value(own()? as f64 / TICKS_PER_SECOND as f64),
            M::get_TotalMilliseconds => {
                let limit = (i64::MAX / TICKS_PER_MILLISECOND) as f64;
                let total = own()? as f64 / TICKS_PER_MILLISECOND as f64;
                double_value(total.clamp(-limit, limit))
            }

            M::Add | M::op_Addition | M::Subtract | M::op_Subtraction => {
                let (left, right) = match method {
                    M::Add | M::Subtract => (own()?, arg_span(0)?),
                    _ => (arg_span(0)?, arg_span(1)?),
                };
                let result = match method {
                    M::Add | M::op_Addition => left.checked_add(right),
                    _ => left.checked_sub(right),
                };
                result.map(value).ok_or(OVERFLOW)
            }
            M::Negate | M::op_UnaryNegation => {
                let ticks = match method {
                    M::Negate => own()?,
                    _ => arg_span(0)?,
                };
                ticks.checked_neg().map(value).ok_or(OVERFLOW)
            }
            M::op_UnaryPlus => Ok(value(arg_span(0)?)),
            M::Duration => own()?.checked_abs().map(value).ok_or(OVERFLOW),
            M::Multiply
            | M::op_Multiply
            | M::op_MultiplyScalarFirst
            | M::Divide
            | M::op_Division => {
                let (ticks, operand) = match method {
                    M::Multiply | M::Divide => (own()?, double(args.first()?)?),
                    M::op_MultiplyScalarFirst => (arg_span(1)?, double(args.first()?)?),
                    _ => (arg_span(0)?, double(args.get(1)?)?),
                };
                if operand.is_nan() {
                    return Some(Err(SystemType::ArgumentException));
                }
                let product = match method {
                    M::Divide | M::op_Division => ticks as f64 / operand,
                    _ => ticks as f64 * operand,
                };
                from_double_ticks(product.round_ties_even())
            }
            M::DivideSpan => double_value(own()? as f64 / arg_span(0)? as f64),
            M::op_DivisionSpan => double_value(arg_span(0)? as f64 / arg_span(1)? as f64),

            M::op_Equality | M::EqualsStatic => boolean(arg_span(0)? == arg_span(1)?),
            M::op_Inequality => boolean(arg_span(0)? != arg_span(1)?),
            M::op_LessThan => boolean(arg_span(0)? < arg_span(1)?),
            M::op_LessThanOrEqual => boolean(arg_span(0)? <= arg_span(1)?),
            M::op_GreaterThan => boolean(arg_span(0)? > arg_span(1)?),
            M::op_GreaterThanOrEqual => boolean(arg_span(0)? >= arg_span(1)?),
            M::Compare => ordering(arg_span(0)?, arg_span(1)?),
            M::Equals => boolean(own()? == arg_span(0)?),
            M::EqualsObject => return equals_object(own()?, args.first()?, span),
            M::CompareTo => ordering(own()?, arg_span(0)?),
            M::CompareToObject => compare_to_object(own()?, args.first()?, span),
            M::GetHashCode => hash(own()?),

            M::ToString => formatted(format::time_span(own()?, None)),
            M::ToStringFormat | M::ToStringFormatProvider => {
                formatted(format::time_span(own()?, string(args.first()?)?.as_deref()))
            }
        })
    })
}
