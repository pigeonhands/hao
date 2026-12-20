//! `TimeSpan` is held by value: built, measured, combined and formatted as
//! on .NET 9, whose results the expected values are.

mod common_structs;

use common_structs::{ldc_r8, span_ticks, thrown, Fixture};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{
    StringMethod, SystemType, TimeSpanField, TimeSpanMethod as T, WellKnownField,
};
use hao::prelude::*;
use hao_vm::{Value, VmError};

/// `new TimeSpan(parts…)`, by the constructor taking that many `int`s.
fn new_span(f: &mut Fixture, e: &mut Emitter, parts: &[i32]) {
    let ctor = f.method(match parts.len() {
        3 => T::CtorHms,
        4 => T::CtorDhms,
        _ => T::CtorDhmsMilliseconds,
    });
    for &part in parts {
        e.ldc_i4(part);
    }
    e.newobj(ctor);
}

/// `TimeSpan.FromTicks(ticks)`.
fn from_ticks(f: &mut Fixture, e: &mut Emitter, ticks: i64) {
    let from = f.method(T::FromTicks);
    e.ldc_i8(ticks).call(from);
}

/// Calls instance `method` on the span on the stack, after `args`.
fn on(f: &mut Fixture, e: &mut Emitter, method: T, args: impl FnOnce(&mut Emitter)) {
    let token = f.method(method);
    let span = f.ty(SystemType::TimeSpan);
    let local = e.declare_local(span);
    e.stloc(local).ldloca(local);
    args(e);
    e.call(token);
}

fn span_of(
    f: &mut Fixture,
    body: impl FnOnce(&mut Fixture, &mut Emitter),
) -> Result<Value, VmError> {
    let span = f.ty(SystemType::TimeSpan);
    f.run(span, |f, e| {
        body(f, e);
        e.ret();
    })
}

fn text_of(
    f: &mut Fixture,
    body: impl FnOnce(&mut Fixture, &mut Emitter),
) -> Result<Value, VmError> {
    f.run(TypeSig::STRING, |f, e| {
        body(f, e);
        e.ret();
    })
}

#[test]
fn the_constant_format() {
    let mut f = Fixture::new();
    let cases: [(&[i32], Option<&str>, &str); 2] = [
        (&[-1, -2, -3, -4, -5], None, "-1.02:03:04.0050000"),
        (&[0, 2, 3, 4], Some("c"), "02:03:04"),
    ];
    for (parts, format, expected) in cases {
        let value = text_of(&mut f, |f, e| {
            new_span(f, e, parts);
            match format {
                None => on(f, e, T::ToString, |_| {}),
                Some(format) => on(f, e, T::ToStringFormat, |e| {
                    e.ldstr(format);
                }),
            }
        });
        assert_eq!(value.ok(), Some(Value::Str(expected.into())), "{parts:?}");
    }
    for (field, expected) in [
        (TimeSpanField::MaxValue, "10675199.02:48:05.4775807"),
        (TimeSpanField::MinValue, "-10675199.02:48:05.4775808"),
    ] {
        let value = text_of(&mut f, |f, e| {
            let token = f.field(WellKnownField::TimeSpan(field));
            e.ldsfld(token);
            on(f, e, T::ToString, |_| {});
        });
        assert_eq!(value.ok(), Some(Value::Str(expected.into())));
    }
    let value = text_of(&mut f, |f, e| {
        from_ticks(f, e, 1);
        on(f, e, T::ToString, |_| {});
    });
    assert_eq!(value.ok(), Some(Value::Str("00:00:00.0000001".into())));
}

#[test]
fn custom_formats() {
    let mut f = Fixture::new();
    for (parts, format, expected) in [
        ([3, 2, 3, 4, 50], "d\\.hh\\:mm\\:ss\\.fff", "3.02:03:04.050"),
        ([-3, -2, -3, -4, -50], "dd\\:hh\\:FFF", "03:02:05"),
    ] {
        let value = text_of(&mut f, |f, e| {
            new_span(f, e, &parts);
            on(f, e, T::ToStringFormat, |e| {
                e.ldstr(format);
            });
        });
        assert_eq!(value.ok(), Some(Value::Str(expected.into())), "{format}");
    }
    // A separator must be quoted or escaped.
    let value = text_of(&mut f, |f, e| {
        from_ticks(f, e, 1);
        on(f, e, T::ToStringFormat, |e| {
            e.ldstr("hh:mm");
        });
    });
    assert_eq!(thrown(value), "System.FormatException");
}

#[test]
fn components_of_a_negative_span_are_negative() {
    let mut f = Fixture::new();
    for (getter, expected) in [
        (T::get_Days, -3),
        (T::get_Hours, -2),
        (T::get_Minutes, -3),
        (T::get_Seconds, -4),
        (T::get_Milliseconds, -50),
    ] {
        let value = f.run(TypeSig::INT32, |f, e| {
            new_span(f, e, &[-3, -2, -3, -4, -50]);
            on(f, e, getter, |_| {});
            e.ret();
        });
        assert_eq!(value.ok(), Some(Value::I32(expected)), "{getter:?}");
    }
}

#[test]
fn factories_truncate_and_check_their_range() {
    let mut f = Fixture::new();
    for (method, amount, expected) in [
        (T::FromSeconds, 1.23456789, 12_345_678),
        (T::FromDays, 1e-9, 864),
        (T::FromMilliseconds, 0.00005, 0),
    ] {
        let value = span_of(&mut f, |f, e| {
            let token = f.method(method);
            ldc_r8(e, amount);
            e.call(token);
        });
        assert_eq!(span_ticks(value), expected, "{method:?}({amount})");
    }
    for (method, amount, exception) in [
        (T::FromMilliseconds, f64::NAN, "System.ArgumentException"),
        (T::FromDays, 1e20, "System.OverflowException"),
    ] {
        let value = span_of(&mut f, |f, e| {
            let token = f.method(method);
            ldc_r8(e, amount);
            e.call(token);
        });
        assert_eq!(thrown(value), exception, "{method:?}({amount})");
    }
    let value = span_of(&mut f, |f, e| {
        let token = f.method(T::FromDaysInt);
        e.ldc_i4(i32::MAX).call(token);
    });
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
    let value = span_of(&mut f, |f, e| {
        let token = f.method(T::FromMillisecondsInt);
        e.ldc_i8(2).ldc_i8(500).call(token);
    });
    assert_eq!(span_ticks(value), 25_000);
    let value = span_of(&mut f, |f, e| new_span(f, e, &[1, 25, 61, 61, 1001]));
    assert_eq!(span_ticks(value), 1_801_220_010_000);
    let value = span_of(&mut f, |f, e| new_span(f, e, &[i32::MAX, 0, 0]));
    assert_eq!(thrown(value), "System.ArgumentOutOfRangeException");
}

#[test]
fn scaling_rounds_half_to_even() {
    let mut f = Fixture::new();
    for (ticks, method, operand, expected) in [
        (3, T::op_Multiply, 2.5, 8),
        (5, T::op_Multiply, 0.5, 2),
        (5, T::op_Division, 2.0, 2),
    ] {
        let value = span_of(&mut f, |f, e| {
            from_ticks(f, e, ticks);
            ldc_r8(e, operand);
            let token = f.method(method);
            e.call(token);
        });
        assert_eq!(span_ticks(value), expected, "{ticks} {method:?} {operand}");
    }
    for (operand, exception) in [
        (0.0, "System.OverflowException"),
        (f64::NAN, "System.ArgumentException"),
    ] {
        let value = span_of(&mut f, |f, e| {
            from_ticks(f, e, 5);
            ldc_r8(e, operand);
            let token = f.method(T::op_Division);
            e.call(token);
        });
        assert_eq!(thrown(value), exception, "/ {operand}");
    }
    let value = f.run(TypeSig::FLOAT64, |f, e| {
        from_ticks(f, e, 5);
        from_ticks(f, e, 2);
        let token = f.method(T::op_DivisionSpan);
        e.call(token).ret();
    });
    assert_eq!(
        value.ok(),
        Some(Value::F64(2.5, hao_vm::value::FloatWidth::R8))
    );
}

#[test]
fn overflow_throws() {
    let mut f = Fixture::new();
    for method in [T::Negate, T::Duration] {
        let value = span_of(&mut f, |f, e| {
            let min = f.field(WellKnownField::TimeSpan(TimeSpanField::MinValue));
            e.ldsfld(min);
            on(f, e, method, |_| {});
        });
        assert_eq!(thrown(value), "System.OverflowException", "{method:?}");
    }
    let value = span_of(&mut f, |f, e| {
        let max = f.field(WellKnownField::TimeSpan(TimeSpanField::MaxValue));
        e.ldsfld(max);
        from_ticks(f, e, 1);
        let add = f.method(T::op_Addition);
        e.call(add);
    });
    assert_eq!(thrown(value), "System.OverflowException");
}

#[test]
fn totals_and_hash() {
    let mut f = Fixture::new();
    let value = f.run(TypeSig::FLOAT64, |f, e| {
        from_ticks(f, e, 12_345);
        on(f, e, T::get_TotalMilliseconds, |_| {});
        e.ret();
    });
    assert_eq!(
        value.ok(),
        Some(Value::F64(1.2345, hao_vm::value::FloatWidth::R8))
    );
    let value = f.run(TypeSig::FLOAT64, |f, e| {
        new_span(f, e, &[36, 0, 0]);
        on(f, e, T::get_TotalDays, |_| {});
        e.ret();
    });
    assert_eq!(
        value.ok(),
        Some(Value::F64(1.5, hao_vm::value::FloatWidth::R8))
    );
    let value = f.run(TypeSig::INT32, |f, e| {
        from_ticks(f, e, 0x1_0000_0002);
        on(f, e, T::GetHashCode, |_| {});
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(3)));
}

#[test]
fn a_boxed_span_renders_and_compares() {
    let mut f = Fixture::new();
    // string.Concat((object)span) renders it.
    let value = text_of(&mut f, |f, e| {
        new_span(f, e, &[2, 3, 4]);
        let ty = f.token_of(SystemType::TimeSpan);
        let concat = f.method(StringMethod::ConcatObj);
        e.box_(ty).call(concat);
    });
    assert_eq!(value.ok(), Some(Value::Str("02:03:04".into())));
    // span.Equals((object)new TimeSpan(…)): equal to a box of the same span,
    // not to a boxed int.
    for (boxed_span, expected) in [(true, 1), (false, 0)] {
        let value = f.run(TypeSig::INT32, |f, e| {
            new_span(f, e, &[2, 3, 4]);
            let span_type = f.token_of(SystemType::TimeSpan);
            let int_type = f.token_of(SystemType::Int32);
            let ctor = f.method(T::CtorHms);
            on(f, e, T::EqualsObject, |e| {
                if boxed_span {
                    e.ldc_i4(2).ldc_i4(3).ldc_i4(4).newobj(ctor).box_(span_type);
                } else {
                    e.ldc_i4(7).box_(int_type);
                }
            });
            e.ret();
        });
        assert_eq!(
            value.ok(),
            Some(Value::I32(expected)),
            "boxed span: {boxed_span}"
        );
    }
    let value = f.run(TypeSig::INT32, |f, e| {
        from_ticks(f, e, 0);
        on(f, e, T::CompareToObject, |e| {
            e.op(OpCode::Ldnull);
        });
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
}
