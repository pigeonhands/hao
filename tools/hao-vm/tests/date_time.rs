//! `DateTime` is held by value: constructed, read, moved and formatted as on
//! .NET 9, whose results the expected values are.

mod common_structs;

use common_structs::{date_data, ldc_r8, thrown, Fixture};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{
    DateTimeField, DateTimeMethod as D, SystemType, TimeSpanMethod, WellKnownField,
};
use hao::prelude::*;
use hao_vm::{BclValue, EnvProvider, Value};

/// 2024-02-29 13:45:30.1234567, unspecified kind.
const BASE_TICKS: u64 = 638_448_111_301_234_567;
const UTC: u64 = 1 << 62;
const LOCAL: u64 = 2 << 62;

/// Pushes the base date: `new DateTime(2024, 2, 29, 13, 45, 30, 123).AddTicks(4567)`.
fn base(f: &mut Fixture, e: &mut Emitter) {
    let ctor = f.method(D::CtorDateTimeMilliseconds);
    let add_ticks = f.method(D::AddTicks);
    let date = f.ty(SystemType::DateTime);
    let local = e.declare_local(date);
    for part in [2024, 2, 29, 13, 45, 30, 123] {
        e.ldc_i4(part);
    }
    e.newobj(ctor).stloc(local);
    e.ldloca(local).ldc_i8(4567).call(add_ticks);
}

/// Calls instance `method` on the date on the stack, through a local.
fn on(f: &mut Fixture, e: &mut Emitter, method: D) {
    let token = f.method(method);
    let date = f.ty(SystemType::DateTime);
    let local = e.declare_local(date);
    e.stloc(local).ldloca(local);
    e.call(token);
}

/// The base date with `method` called on it (after `args` are pushed).
fn base_then(
    f: &mut Fixture,
    ret: TypeSig,
    method: D,
    args: impl FnOnce(&mut Emitter),
) -> Result<Value, hao_vm::VmError> {
    f.run(ret, |f, e| {
        base(f, e);
        let token = f.method(method);
        let date = f.ty(SystemType::DateTime);
        let local = e.declare_local(date);
        e.stloc(local).ldloca(local);
        args(e);
        e.call(token);
        e.ret();
    })
}

#[test]
fn a_date_is_built_and_read() {
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    let value = f.run(date, |f, e| {
        base(f, e);
        e.ret();
    });
    assert_eq!(date_data(value), BASE_TICKS);
    for (getter, expected) in [
        (D::get_Year, 2024),
        (D::get_Month, 2),
        (D::get_Day, 29),
        (D::get_Hour, 13),
        (D::get_Minute, 45),
        (D::get_Second, 30),
        (D::get_Millisecond, 123),
        (D::get_DayOfWeek, 4),
        (D::get_DayOfYear, 60),
        (D::GetHashCode, -1_182_976_341),
    ] {
        let value = f.run(TypeSig::INT32, |f, e| {
            base(f, e);
            on(f, e, getter);
            e.ret();
        });
        assert_eq!(value.ok(), Some(Value::I32(expected)), "{getter:?}");
    }
}

#[test]
fn a_constructor_on_an_address_stores_the_date() {
    // DateTime d = new DateTime(2000, 1, 2); return d;
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    let value = f.run(date.clone(), |f, e| {
        let ctor = f.method(D::CtorDate);
        let local = e.declare_local(date);
        e.ldloca(local).ldc_i4(2000).ldc_i4(1).ldc_i4(2).call(ctor);
        e.ldloc(local).ret();
    });
    assert_eq!(date_data(value), 630_823_680_000_000_000);
}

#[test]
fn adding_truncates_as_dotnet_does() {
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    for (method, amount, expected) in [
        (D::AddDays, 1.5, 638_449_407_301_234_567),
        (D::AddDays, -0.3333333, 638_447_823_301_263_367),
        (D::AddHours, 0.1, 638_448_114_901_234_567),
        (D::AddMilliseconds, 0.00005, BASE_TICKS),
        (D::AddMilliseconds, 1.99999, 638_448_111_301_254_566),
        (D::AddSeconds, f64::NAN, BASE_TICKS),
    ] {
        let value = base_then(&mut f, date.clone(), method, |e| ldc_r8(e, amount));
        assert_eq!(date_data(value), expected, "{method:?}({amount})");
    }
    // A month that is shorter keeps its last day.
    let value = base_then(&mut f, date.clone(), D::AddYears, |e| {
        e.ldc_i4(1);
    });
    assert_eq!(date_data(value), 638_763_471_301_234_567);
    let value = base_then(&mut f, date, D::AddMonths, |e| {
        e.ldc_i4(-13);
    });
    assert_eq!(date_data(value), 638_105_967_301_234_567);
}

#[test]
fn out_of_range_throws() {
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    let value = base_then(&mut f, date.clone(), D::AddMonths, |e| {
        e.ldc_i4(96_000);
    });
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
    let value = base_then(&mut f, date.clone(), D::AddDays, |e| ldc_r8(e, 1e7));
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
    let value = f.run(date.clone(), |f, e| {
        let max = f.field(WellKnownField::DateTime(DateTimeField::MaxValue));
        e.ldsfld(max);
        let add = f.method(D::AddTicks);
        let local = e.declare_local(f.ty(SystemType::DateTime));
        e.stloc(local).ldloca(local).ldc_i8(1).call(add).ret();
    });
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
    let value = f.run(date.clone(), |f, e| {
        let ctor = f.method(D::CtorDateTime);
        for part in [2024, 1, 1, 0, 0, 60] {
            e.ldc_i4(part);
        }
        e.newobj(ctor).ret();
    });
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
    let value = f.run(date, |f, e| {
        let ctor = f.method(D::CtorTicksKind);
        e.ldc_i8(5).ldc_i4(3).newobj(ctor).ret();
    });
    assert_eq!(thrown(value), "System.ArgumentException");
    let value = f.run(TypeSig::INT32, |f, e| {
        let days = f.method(D::DaysInMonth);
        e.ldc_i4(2024).ldc_i4(13).call(days).ret();
    });
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
}

#[test]
fn culture_free_formats() {
    let mut f = Fixture::new();
    for (format, utc, expected) in [
        ("o", false, "2024-02-29T13:45:30.1234567"),
        ("o", true, "2024-02-29T13:45:30.1234567Z"),
        ("s", false, "2024-02-29T13:45:30"),
        ("u", false, "2024-02-29 13:45:30Z"),
        ("R", false, "Thu, 29 Feb 2024 13:45:30 GMT"),
        ("yyyy-MM-dd HH:mm:ss.fff", false, "2024-02-29 13:45:30.123"),
        (
            "y yy yyy yyyyy M d h H m s",
            false,
            "24 24 2024 02024 2 29 1 13 45 30",
        ),
        ("ss.FFFFFFF", false, "30.1234567"),
        ("'at' HH\\h mm%m 'x'", false, "at 13h 4545 x"),
        ("%d", false, "29"),
        ("HH K zzz z zz", true, "13 Z +00:00 +0 +00"),
        ("HH[K]", false, "13[]"),
    ] {
        let value = f.run(TypeSig::STRING, |f, e| {
            base(f, e);
            if utc {
                let specify = f.method(D::SpecifyKind);
                e.ldc_i4(1).call(specify);
            }
            let date = f.ty(SystemType::DateTime);
            let local = e.declare_local(date);
            let to_string = f.method(D::ToStringFormat);
            e.stloc(local)
                .ldloca(local)
                .ldstr(format)
                .call(to_string)
                .ret();
        });
        assert_eq!(value.ok(), Some(Value::Str(expected.into())), "{format}");
    }
    // A missing fraction takes its `.` with it.
    let value = f.run(TypeSig::STRING, |f, e| {
        let ctor = f.method(D::CtorDateTime);
        for part in [2024, 1, 1, 1, 2, 3] {
            e.ldc_i4(part);
        }
        e.newobj(ctor);
        let local = e.declare_local(f.ty(SystemType::DateTime));
        let to_string = f.method(D::ToStringFormat);
        e.stloc(local)
            .ldloca(local)
            .ldstr("HH:mm:ss.FFF")
            .call(to_string)
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::Str("01:02:03".into())));
    let value = base_then(&mut f, TypeSig::STRING, D::ToStringFormat, |e| {
        e.ldstr("ffffffff");
    });
    assert_eq!(thrown(value), "System.FormatException");
}

#[test]
fn the_culture_s_format_is_unknown_and_the_run_goes_on() {
    // string s = date.ToString(); return 5;
    let mut f = Fixture::new();
    let (value, report) = f.run_reported(TypeSig::INT32, vec![], &[], |f, e| {
        base(f, e);
        on(f, e, D::ToString);
        e.op(OpCode::Pop).ldc_i4(5).ret();
    });
    assert_eq!(value, Some(Value::I32(5)));
    assert!(report.stop.is_none());
}

#[test]
fn an_unknown_date_gives_unknown_results() {
    // static int Year(DateTime d) => d.AddDays(1).Year;
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    let (value, report) = f.run_reported(TypeSig::INT32, vec![date], &[Value::Unknown], |f, e| {
        let add_days = f.method(D::AddDays);
        e.emit(hao::dotnet::il::Instruction::new(
            OpCode::Ldarga_S,
            hao::dotnet::il::Operand::Arg(0),
        ));
        ldc_r8(e, 1.0);
        e.call(add_days);
        on(f, e, D::get_Year);
        e.ret();
    });
    assert_eq!(value, None);
    assert!(report.stop.is_none(), "{:?}", report.stop);
}

#[test]
fn a_default_date_is_the_first_day() {
    // DateTime d = default; return d.Year;
    let mut f = Fixture::new();
    let value = f.run(TypeSig::INT32, |f, e| {
        let date = f.ty(SystemType::DateTime);
        let ty = f.token_of(SystemType::DateTime);
        let year = f.method(D::get_Year);
        let local = e.declare_local(date);
        e.ldloca(local).initobj(ty);
        e.ldloca(local).call(year).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
}

#[test]
fn binary_and_epoch() {
    let mut f = Fixture::new();
    let value = f.run(TypeSig::INT64, |f, e| {
        base(f, e);
        let specify = f.method(D::SpecifyKind);
        e.ldc_i4(1).call(specify);
        on(f, e, D::ToBinary);
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I64(5_250_134_129_728_622_471)));
    let date = f.ty(SystemType::DateTime);
    let value = f.run(date, |f, e| {
        let epoch = f.field(WellKnownField::DateTime(DateTimeField::UnixEpoch));
        e.ldsfld(epoch).ret();
    });
    assert_eq!(date_data(value), 621_355_968_000_000_000 | UTC);
}

struct TwoHoursAhead;

impl EnvProvider for TwoHoursAhead {
    fn utc_now_ticks(&self) -> i64 {
        // 2000-01-01T23:00:00Z
        630_822_816_000_000_000 + 23 * 36_000_000_000
    }
    fn local_utc_offset_ticks(&self) -> i64 {
        2 * 36_000_000_000
    }
}

#[test]
fn the_clock_is_the_environment_s() {
    let mut f = Fixture::new();
    let date = f.ty(SystemType::DateTime);
    let value = f.run(date.clone(), |f, e| {
        let now = f.method(D::get_UtcNow);
        e.call(now).ret();
    });
    assert_eq!(date_data(value), 630_822_816_000_000_000 | UTC);

    // Local time is a day later: 2000-01-02T01:00.
    let value = f.run_in(&TwoHoursAhead, date.clone(), |f, e| {
        let now = f.method(D::get_Now);
        e.call(now).ret();
    });
    assert_eq!(date_data(value), 630_823_716_000_000_000 | LOCAL);
    let value = f.run_in(&TwoHoursAhead, date.clone(), |f, e| {
        let today = f.method(D::get_Today);
        e.call(today).ret();
    });
    assert_eq!(date_data(value), 630_823_680_000_000_000 | LOCAL);
    // Round trip through UTC.
    let value = f.run_in(&TwoHoursAhead, date, |f, e| {
        let now = f.method(D::get_Now);
        e.call(now);
        on(f, e, D::ToUniversalTime);
        e.ret();
    });
    assert_eq!(date_data(value), 630_823_644_000_000_000 | UTC);
}

#[test]
fn dates_compare_by_ticks_whatever_their_kind() {
    let mut f = Fixture::new();
    let value = f.run(TypeSig::BOOL, |f, e| {
        base(f, e);
        base(f, e);
        let specify = f.method(D::SpecifyKind);
        e.ldc_i4(1).call(specify);
        let equal = f.method(D::op_Equality);
        e.call(equal).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
    // later - earlier is a TimeSpan.
    let span = f.ty(SystemType::TimeSpan);
    let value = f.run(span, |f, e| {
        base(f, e);
        let ctor = f.method(D::CtorDate);
        e.ldc_i4(2024).ldc_i4(2).ldc_i4(28).newobj(ctor);
        let minus = f.method(D::op_Subtraction);
        e.call(minus).ret();
    });
    assert_eq!(
        value.ok(),
        Some(Value::Bcl(BclValue::TimeSpan(
            BASE_TICKS as i64 - 638_446_752_000_000_000
        )))
    );
    // `TimeOfDay` is one too.
    let value = f.run(TypeSig::INT32, |f, e| {
        base(f, e);
        on(f, e, D::get_TimeOfDay);
        let span = f.ty(SystemType::TimeSpan);
        let hours = f.method(TimeSpanMethod::get_Hours);
        let local = e.declare_local(span);
        e.stloc(local).ldloca(local).call(hours).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(13)));
}
