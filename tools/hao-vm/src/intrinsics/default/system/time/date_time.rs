//! `System.DateTime`: ticks since 0001-01-01 and a `DateTimeKind`, packed as
//! .NET packs them (see [`BclValue::DateTime`]).

use hao::prelude::well_known::{DateTimeMethod, SystemType};

use crate::bcl_value::{date_ticks, DATE_KIND_SHIFT, DATE_TICKS_MASK};
use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;
use crate::{BclValue, EnvProvider};

use super::super::value_struct::{boolean, double, run, string, Outcome, Shape};
use super::calendar::{
    date_from_days, days_from_date, days_in_month, is_leap_year, DAYS_TO_10000, MAX_TICKS,
    TICKS_PER_DAY, TICKS_PER_HOUR, TICKS_PER_MILLISECOND, TICKS_PER_MINUTE, TICKS_PER_SECOND,
};
use super::format::{self, DateToFormat};
use super::{compare_to_object, date, equals_object, formatted, hash, ordering, span, time_span};

const OUT_OF_RANGE: SystemType = SystemType::ArgumentOutOfRangeException;
const ARGUMENT: SystemType = SystemType::ArgumentException;

const UNSPECIFIED: u64 = 0;
const UTC: u64 = 1;
const LOCAL: u64 = 2;
/// `ToBinary`'s mark of a local time, whose ticks it stores as UTC.
const BINARY_LOCAL: u64 = 1 << 63;
/// The tick count `ToBinary` wraps a negative UTC time of a local date around.
const TICKS_CEILING: i64 = 1 << 62;

/// A `DateTime` of `ticks` and `kind`.
fn value(ticks: i64, kind: u64) -> Value {
    Value::Bcl(BclValue::DateTime(ticks as u64 | kind << DATE_KIND_SHIFT))
}

/// A `DateTime` of `ticks` and `kind`, if the ticks are in range.
fn checked(ticks: Option<i64>, kind: u64) -> Outcome {
    match ticks {
        Some(ticks) if (0..=MAX_TICKS).contains(&ticks) => Ok(value(ticks, kind)),
        _ => Err(OUT_OF_RANGE),
    }
}

/// The `DateTimeKind` stored in `data`; .NET's ambiguous-local mark is local.
fn kind(data: u64) -> u64 {
    (data >> DATE_KIND_SHIFT).min(LOCAL)
}

/// A `DateTimeKind` argument, or `ArgumentException`.
fn kind_arg(value: &Value) -> Option<Result<u64, SystemType>> {
    let kind = value.as_i64()?;
    Some(
        u64::try_from(kind)
            .ok()
            .filter(|&k| k <= LOCAL)
            .ok_or(ARGUMENT),
    )
}

/// The ticks of a valid date and time, or `ArgumentOutOfRangeException`.
fn ticks_of(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    millisecond: i64,
) -> Result<i64, SystemType> {
    let valid = (1..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..60).contains(&second)
        && (0..1000).contains(&millisecond);
    if !valid {
        return Err(OUT_OF_RANGE);
    }
    Ok(days_from_date(year, month, day) * TICKS_PER_DAY
        + hour * TICKS_PER_HOUR
        + minute * TICKS_PER_MINUTE
        + second * TICKS_PER_SECOND
        + millisecond * TICKS_PER_MILLISECOND)
}

/// `AddDays(double)` and its kin: whole units, then the fraction's ticks,
/// each truncated. `NaN` adds nothing.
fn add_units(data: u64, count: f64, max_units: i64, ticks_per_unit: i64) -> Outcome {
    if count.abs() > max_units as f64 {
        return Err(OUT_OF_RANGE);
    }
    let whole = count.trunc();
    let fraction = count - whole;
    let ticks = (whole as i64) * ticks_per_unit + (fraction * ticks_per_unit as f64) as i64;
    checked(date_ticks(data).checked_add(ticks), kind(data))
}

/// `AddMonths`: the same day, or the month's last if it is shorter.
fn add_months(data: u64, months: i64) -> Outcome {
    if !(-120_000..=120_000).contains(&months) {
        return Err(OUT_OF_RANGE);
    }
    let ticks = date_ticks(data);
    let (year, month, day) = date_from_days(ticks / TICKS_PER_DAY);
    let index = month - 1 + months;
    let (year, month) = (year + index.div_euclid(12), index.rem_euclid(12) + 1);
    if !(1..=9999).contains(&year) {
        return Err(OUT_OF_RANGE);
    }
    let day = day.min(days_in_month(year, month));
    let ticks = days_from_date(year, month, day) * TICKS_PER_DAY + ticks % TICKS_PER_DAY;
    Ok(value(ticks, kind(data)))
}

/// `ticks` moved by `offset`, kept within the calendar (as `ToLocalTime`
/// and `ToUniversalTime` keep it).
fn shifted(ticks: i64, offset: i64, kind: u64) -> Value {
    value(ticks.saturating_add(offset).clamp(0, MAX_TICKS), kind)
}

/// A `DateTime` member; `newobj` says a constructor runs as `newobj`.
pub(in super::super) fn call(
    method: DateTimeMethod,
    emu: &mut Emulator,
    newobj: bool,
    env: &dyn EnvProvider,
) -> Option<Intrinsic> {
    use DateTimeMethod as M;
    let shape = Shape {
        params: method.param_count() as usize,
        instance: method.is_instance(),
        constructor: method.method_name() == ".ctor",
        newobj,
    };
    let offset = env.local_utc_offset_ticks();
    let utc_now = env.utc_now_ticks();
    run(emu, shape, |this, args| {
        let own = || date(this?);
        let int = |index: usize| args.get(index)?.as_i64();
        let arg_date = |index: usize| date(args.get(index)?);
        let arg_span = |index: usize| span(args.get(index)?);
        let ticks = |data: u64| date_ticks(data);
        let own_ticks = || Some(ticks(own()?));
        let ticks_ratio = |data: u64| move |per: i64| date_ticks(data) / per;
        Some(match method {
            M::CtorTicks => checked(Some(int(0)?), UNSPECIFIED),
            M::CtorTicksKind => match kind_arg(args.get(1)?)? {
                Ok(kind) => checked(Some(int(0)?), kind),
                Err(exception) => Err(exception),
            },
            M::CtorDate => ticks_of(int(0)?, int(1)?, int(2)?, 0, 0, 0, 0)
                .map(|ticks| value(ticks, UNSPECIFIED)),
            M::CtorDateTime => ticks_of(int(0)?, int(1)?, int(2)?, int(3)?, int(4)?, int(5)?, 0)
                .map(|ticks| value(ticks, UNSPECIFIED)),
            M::CtorDateTimeMilliseconds => ticks_of(
                int(0)?,
                int(1)?,
                int(2)?,
                int(3)?,
                int(4)?,
                int(5)?,
                int(6)?,
            )
            .map(|ticks| value(ticks, UNSPECIFIED)),
            M::CtorDateTimeKind => {
                let ticks = ticks_of(int(0)?, int(1)?, int(2)?, int(3)?, int(4)?, int(5)?, 0);
                match (ticks, kind_arg(args.get(6)?)?) {
                    (Ok(ticks), Ok(kind)) => Ok(value(ticks, kind)),
                    (Err(exception), _) | (_, Err(exception)) => Err(exception),
                }
            }

            M::get_UtcNow => checked(Some(utc_now), UTC),
            M::get_Now => Ok(shifted(utc_now, offset, LOCAL)),
            M::get_Today => {
                let now = utc_now.saturating_add(offset).clamp(0, MAX_TICKS);
                Ok(value(now - now % TICKS_PER_DAY, LOCAL))
            }

            M::get_Year | M::get_Month | M::get_Day => {
                let (year, month, day) = date_from_days(own_ticks()? / TICKS_PER_DAY);
                let part = match method {
                    M::get_Year => year,
                    M::get_Month => month,
                    _ => day,
                };
                Ok(Value::I32(part as i32))
            }
            M::get_Hour => Ok(Value::I32(
                (ticks_ratio(own()?)(TICKS_PER_HOUR) % 24) as i32,
            )),
            M::get_Minute => Ok(Value::I32(
                (ticks_ratio(own()?)(TICKS_PER_MINUTE) % 60) as i32,
            )),
            M::get_Second => Ok(Value::I32(
                (ticks_ratio(own()?)(TICKS_PER_SECOND) % 60) as i32,
            )),
            M::get_Millisecond => Ok(Value::I32(
                (ticks_ratio(own()?)(TICKS_PER_MILLISECOND) % 1000) as i32,
            )),
            M::get_Ticks => Ok(Value::I64(own_ticks()?)),
            M::get_Date => {
                let data = own()?;
                let ticks = ticks(data);
                Ok(value(ticks - ticks % TICKS_PER_DAY, kind(data)))
            }
            M::get_Kind => Ok(Value::I32(kind(own()?) as i32)),
            M::get_DayOfWeek => Ok(Value::I32(((own_ticks()? / TICKS_PER_DAY + 1) % 7) as i32)),
            M::get_DayOfYear => {
                let days = own_ticks()? / TICKS_PER_DAY;
                let (year, _, _) = date_from_days(days);
                Ok(Value::I32((days - days_from_date(year, 1, 1) + 1) as i32))
            }
            M::get_TimeOfDay => Ok(time_span::value(own_ticks()? % TICKS_PER_DAY)),

            M::Add | M::AddTicks => {
                let delta = match method {
                    M::Add => arg_span(0)?,
                    _ => int(0)?,
                };
                let data = own()?;
                checked(ticks(data).checked_add(delta), kind(data))
            }
            M::AddMilliseconds | M::AddSeconds | M::AddMinutes | M::AddHours | M::AddDays => {
                let per = match method {
                    M::AddMilliseconds => TICKS_PER_MILLISECOND,
                    M::AddSeconds => TICKS_PER_SECOND,
                    M::AddMinutes => TICKS_PER_MINUTE,
                    M::AddHours => TICKS_PER_HOUR,
                    _ => TICKS_PER_DAY,
                };
                let max_units = DAYS_TO_10000 * (TICKS_PER_DAY / per);
                add_units(own()?, double(args.first()?)?, max_units, per)
            }
            M::AddMonths => add_months(own()?, int(0)?),
            M::AddYears => {
                let years = int(0)?;
                if !(-10_000..=10_000).contains(&years) {
                    Err(OUT_OF_RANGE)
                } else {
                    add_months(own()?, years * 12)
                }
            }
            M::Subtract => Ok(time_span::value(own_ticks()? - ticks(arg_date(0)?))),
            M::SubtractSpan => {
                let data = own()?;
                checked(ticks(data).checked_sub(arg_span(0)?), kind(data))
            }
            M::op_Addition => {
                let data = arg_date(0)?;
                checked(ticks(data).checked_add(arg_span(1)?), kind(data))
            }
            M::op_SubtractionSpan => {
                let data = arg_date(0)?;
                checked(ticks(data).checked_sub(arg_span(1)?), kind(data))
            }
            M::op_Subtraction => Ok(time_span::value(ticks(arg_date(0)?) - ticks(arg_date(1)?))),

            M::op_Equality | M::EqualsStatic => boolean(ticks(arg_date(0)?) == ticks(arg_date(1)?)),
            M::op_Inequality => boolean(ticks(arg_date(0)?) != ticks(arg_date(1)?)),
            M::op_LessThan => boolean(ticks(arg_date(0)?) < ticks(arg_date(1)?)),
            M::op_LessThanOrEqual => boolean(ticks(arg_date(0)?) <= ticks(arg_date(1)?)),
            M::op_GreaterThan => boolean(ticks(arg_date(0)?) > ticks(arg_date(1)?)),
            M::op_GreaterThanOrEqual => boolean(ticks(arg_date(0)?) >= ticks(arg_date(1)?)),
            M::Compare => ordering(ticks(arg_date(0)?), ticks(arg_date(1)?)),
            M::Equals => boolean(own_ticks()? == ticks(arg_date(0)?)),
            M::EqualsObject => {
                return equals_object(own_ticks()?, args.first()?, |v| date(v).map(date_ticks))
            }
            M::CompareTo => ordering(own_ticks()?, ticks(arg_date(0)?)),
            M::CompareToObject => {
                compare_to_object(own_ticks()?, args.first()?, |v| date(v).map(date_ticks))
            }
            M::GetHashCode => hash(own_ticks()?),

            M::DaysInMonth => {
                let (year, month) = (int(0)?, int(1)?);
                if !(1..=12).contains(&month) || !(1..=9999).contains(&year) {
                    Err(OUT_OF_RANGE)
                } else {
                    Ok(Value::I32(days_in_month(year, month) as i32))
                }
            }
            M::IsLeapYear => {
                let year = int(0)?;
                if !(1..=9999).contains(&year) {
                    Err(OUT_OF_RANGE)
                } else {
                    boolean(is_leap_year(year))
                }
            }
            M::SpecifyKind => match kind_arg(args.get(1)?)? {
                Ok(kind) => Ok(value(ticks(arg_date(0)?), kind)),
                Err(exception) => Err(exception),
            },
            M::ToUniversalTime => {
                let data = own()?;
                Ok(match kind(data) {
                    UTC => Value::Bcl(BclValue::DateTime(data)),
                    _ => shifted(ticks(data), -offset, UTC),
                })
            }
            M::ToLocalTime => {
                let data = own()?;
                Ok(match kind(data) {
                    LOCAL => Value::Bcl(BclValue::DateTime(data)),
                    _ => shifted(ticks(data), offset, LOCAL),
                })
            }
            M::ToBinary => {
                let data = own()?;
                Ok(Value::I64(match kind(data) {
                    LOCAL => {
                        let mut stored = ticks(data) - offset;
                        if stored < 0 {
                            stored += TICKS_CEILING;
                        }
                        (stored as u64 | BINARY_LOCAL) as i64
                    }
                    _ => data as i64,
                }))
            }
            M::FromBinary => {
                let binary = int(0)? as u64;
                let stored = (binary & DATE_TICKS_MASK) as i64;
                if binary & BINARY_LOCAL != 0 {
                    let mut ticks = stored;
                    if ticks > TICKS_CEILING - TICKS_PER_DAY {
                        ticks -= TICKS_CEILING;
                    }
                    ticks += offset;
                    if ticks < 0 {
                        ticks += TICKS_PER_DAY;
                    }
                    match ticks {
                        0..=MAX_TICKS => Ok(value(ticks, LOCAL)),
                        _ => Err(ARGUMENT),
                    }
                } else if stored > MAX_TICKS {
                    Err(ARGUMENT)
                } else {
                    Ok(Value::Bcl(BclValue::DateTime(binary)))
                }
            }

            M::ToString | M::ToStringProvider | M::ToStringFormat | M::ToStringFormatProvider => {
                let data = own()?;
                let date = DateToFormat {
                    ticks: ticks(data),
                    kind: kind(data),
                    local_offset_ticks: offset,
                };
                let format = match method {
                    M::ToStringFormat | M::ToStringFormatProvider => string(args.first()?)?,
                    _ => None,
                };
                formatted(format::date_time(&date, format.as_deref()))
            }
        })
    })
}
