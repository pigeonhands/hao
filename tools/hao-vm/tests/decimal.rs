//! `decimal` arithmetic, rounding, conversion, parsing and formatting give
//! what .NET 9 gives, row for row of a table measured there
//! (`decimal_table`).

mod common_structs;
mod decimal_table;

use std::str::FromStr;

use common_structs::{ldc_r8, Fixture};
use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::{
    DecimalField, DecimalMethod as D, MathMethod, SystemType, WellKnownField, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{BclValue, Value, VmError};
use rust_decimal::Decimal;

/// Pushes `text` as a decimal, the way C# emits a literal:
/// `new decimal(lo, mid, hi, isNegative, scale)`.
fn push(f: &mut Fixture, e: &mut Emitter, text: &str) {
    let number = Decimal::from_str_exact(text).unwrap_or_else(|_| panic!("{text}"));
    let magnitude = number.mantissa().unsigned_abs();
    let ctor = f.method(D::CtorParts);
    e.ldc_i4(magnitude as u32 as i32)
        .ldc_i4((magnitude >> 32) as u32 as i32)
        .ldc_i4((magnitude >> 64) as u32 as i32)
        // A negative zero keeps its sign, as .NET's does.
        .ldc_i4((number.is_sign_negative() || text.starts_with('-')).into())
        .ldc_i4(number.scale() as i32)
        .newobj(ctor);
}

/// What an operation gives back, to read the run's value as .NET's text.
#[derive(Clone, Copy)]
enum Result_ {
    Decimal,
    Int,
    Bool,
    Long,
    Double,
    Float,
    Bits,
    Text,
}

/// The method an operation of the table calls, how many decimals it takes,
/// any further arguments, and what it returns.
fn operation(name: &str) -> (WellKnownMethod, usize, &'static [i32], Result_) {
    use Result_::*;
    let d = |m: D| WellKnownMethod::from(m);
    match name {
        "add" => (d(D::op_Addition), 2, &[], Decimal),
        "sub" => (d(D::op_Subtraction), 2, &[], Decimal),
        "mul" => (d(D::op_Multiply), 2, &[], Decimal),
        "div" => (d(D::op_Division), 2, &[], Decimal),
        "rem" => (d(D::op_Modulus), 2, &[], Decimal),
        "cmp" => (d(D::Compare), 2, &[], Int),
        "eq" => (d(D::op_Equality), 2, &[], Bool),
        "max" => (d(D::Max), 2, &[], Decimal),
        "min" => (d(D::Min), 2, &[], Decimal),
        "mmax" => (MathMethod::MaxDecimal.into(), 2, &[], Decimal),
        "mmin" => (MathMethod::MinDecimal.into(), 2, &[], Decimal),
        "neg" => (d(D::op_UnaryNegation), 1, &[], Decimal),
        "inc" => (d(D::op_Increment), 1, &[], Decimal),
        "round" => (d(D::Round), 1, &[], Decimal),
        "round2" => (d(D::RoundDigits), 1, &[2], Decimal),
        "round2away" => (d(D::RoundDigitsMode), 1, &[2, 1], Decimal),
        "roundzero" => (d(D::RoundMode), 1, &[2], Decimal),
        "roundneg" => (d(D::RoundMode), 1, &[3], Decimal),
        "roundpos" => (d(D::RoundMode), 1, &[4], Decimal),
        "mround" => (MathMethod::RoundDecimal.into(), 1, &[], Decimal),
        "floor" => (d(D::Floor), 1, &[], Decimal),
        "ceil" => (d(D::Ceiling), 1, &[], Decimal),
        "trunc" => (d(D::Truncate), 1, &[], Decimal),
        "abs" => (MathMethod::AbsDecimal.into(), 1, &[], Decimal),
        "sign" => (MathMethod::SignDecimal.into(), 1, &[], Int),
        "hash" => (d(D::GetHashCode), 1, &[], Int),
        "i32" => (d(D::ToI32), 1, &[], Int),
        "i64" => (d(D::ToI64), 1, &[], Long),
        "u8" => (d(D::ToU8), 1, &[], Int),
        "char" => (d(D::ToChar), 1, &[], Int),
        "f64" => (d(D::ToF64), 1, &[], Double),
        "f32" => (d(D::ToF32), 1, &[], Float),
        "bits" => (d(D::GetBits), 1, &[], Bits),
        "str" => (d(D::ToString), 1, &[], Text),
        "strG" => (d(D::ToStringFormat), 1, &[], Text),
        other => panic!("no operation {other}"),
    }
}

/// .NET's text for a run's outcome, as the table writes it.
fn text_of(value: Result<Value, VmError>, kind: Result_) -> String {
    let value = match value {
        Ok(value) => value,
        Err(VmError::Threw {
            description: exception,
            ..
        }) => {
            let name = exception.split(':').next().unwrap_or_default();
            return format!("!{}", name.trim_start_matches("System."));
        }
        Err(other) => return format!("stopped: {other}"),
    };
    match (kind, value) {
        (Result_::Decimal | Result_::Text, Value::Str(text)) => text.to_string().unwrap(),
        (Result_::Int, Value::I32(n)) => n.to_string(),
        (Result_::Bool, Value::I32(n)) => (n != 0).to_string(),
        (Result_::Long, Value::I64(n)) => n.to_string(),
        (Result_::Double, Value::F64(n, _)) => format!("d:{}", n.to_bits()),
        (Result_::Float, Value::F64(n, _)) => format!("f:{}", (n as f32).to_bits()),
        (Result_::Bits, Value::Array(array)) => array
            .borrow()
            .iter()
            .map(|part| part.as_i32().unwrap().to_string())
            .collect::<Vec<_>>()
            .join(","),
        (_, other) => format!("unexpected {other:?}"),
    }
}

/// The table's text with floats as their bits, so both sides compare exactly.
fn expected(text: &str) -> String {
    if let Some(double) = text.strip_prefix("d:") {
        return format!("d:{}", f64::from_str(double).unwrap().to_bits());
    }
    if let Some(float) = text.strip_prefix("f:") {
        return format!("f:{}", f32::from_str(float).unwrap().to_bits());
    }
    text.to_owned()
}

/// Calls `ToString()` on the decimal on the stack.
fn to_string(f: &mut Fixture, e: &mut Emitter) {
    let decimal = f.ty(SystemType::Decimal);
    let to_string = f.method(D::ToString);
    let local = e.declare_local(decimal);
    e.stloc(local).ldloca(local).call(to_string);
}

#[test]
fn operations_match_dotnet() {
    let mut f = Fixture::new();
    let mut mismatches = Vec::new();
    for &(name, left, right, want) in decimal_table::OPERATIONS {
        let (method, decimals, extra, kind) = operation(name);
        let ret = match kind {
            Result_::Decimal | Result_::Text => TypeSig::STRING,
            Result_::Int | Result_::Bool => TypeSig::INT32,
            Result_::Long => TypeSig::INT64,
            Result_::Double | Result_::Float => TypeSig::FLOAT64,
            Result_::Bits => TypeSig::SzArray(Box::new(TypeSig::INT32)),
        };
        let value = f.run(ret, |f, e| {
            let token = f.method(method);
            let instance = matches!(kind, Result_::Text)
                || matches!(method, WellKnownMethod::Decimal(D::GetHashCode));
            push(f, e, left);
            if instance {
                let decimal = f.ty(SystemType::Decimal);
                let local = e.declare_local(decimal);
                e.stloc(local).ldloca(local);
            }
            if decimals == 2 {
                push(f, e, right);
            }
            for &argument in extra {
                e.ldc_i4(argument);
            }
            if name == "strG" {
                e.ldstr("G");
            }
            e.call(token);
            if matches!(kind, Result_::Decimal) {
                to_string(f, e);
            }
            if matches!(kind, Result_::Float) {
                e.op(OpCode::Conv_R8);
            }
            e.ret();
        });
        let got = text_of(value, kind);
        if got != expected(want) {
            mismatches.push(format!("{name}({left}, {right}): got {got}, .NET {want}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn conversions_from_floating_point_match_dotnet() {
    let mut f = Fixture::new();
    let mut mismatches = Vec::new();
    let doubles = decimal_table::FROM_DOUBLE
        .iter()
        .map(|&(x, want)| (x, false, want));
    let floats = decimal_table::FROM_FLOAT
        .iter()
        .map(|&(x, want)| (f64::from(x), true, want));
    for (number, single, want) in doubles.chain(floats) {
        let value = f.run(TypeSig::STRING, |f, e| {
            let convert = f.method(if single { D::FromF32 } else { D::FromF64 });
            if single {
                e.emit(Instruction::new(
                    OpCode::Ldc_R4,
                    Operand::Float32(number as f32),
                ));
            } else {
                ldc_r8(e, number);
            }
            e.call(convert);
            to_string(f, e);
            e.ret();
        });
        let got = text_of(value, Result_::Decimal);
        if got != want {
            mismatches.push(format!("({number}): got {got}, .NET {want}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn parsing_matches_dotnet() {
    let mut f = Fixture::new();
    let mut mismatches = Vec::new();
    for &(text, want) in decimal_table::PARSE {
        let value = f.run(TypeSig::STRING, |f, e| {
            let parse = f.method(D::Parse);
            e.ldstr(text).call(parse);
            to_string(f, e);
            e.ret();
        });
        let got = text_of(value, Result_::Decimal);
        if got != want {
            mismatches.push(format!("Parse({text:?}): got {got}, .NET {want}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn try_parse_writes_its_out_argument() {
    // decimal d; return decimal.TryParse("1.50", out d) ? d.ToString() : "no";
    let mut f = Fixture::new();
    for (text, want) in [("1.50", "1.50"), ("x", "no")] {
        let value = f.run(TypeSig::STRING, |f, e| {
            let decimal = f.ty(SystemType::Decimal);
            let try_parse = f.method(D::TryParse);
            let to_string_method = f.method(D::ToString);
            let local = e.declare_local(decimal);
            let no = e.label();
            e.ldstr(text).ldloca(local).call(try_parse);
            e.branch(OpCode::Brfalse, no);
            e.ldloca(local).call(to_string_method).ret();
            e.mark(no);
            e.ldstr("no").ret();
        });
        assert_eq!(value.ok(), Some(Value::Str(want.into())), "{text}");
    }
}

#[test]
fn constructors_from_parts_and_bits() {
    let mut f = Fixture::new();
    for (scale, want) in [
        (28, "-0.0000000055340232229718589441"),
        (29, "!ArgumentOutOfRangeException"),
    ] {
        let value = f.run(TypeSig::STRING, |f, e| {
            let ctor = f.method(D::CtorParts);
            e.ldc_i4(1)
                .ldc_i4(2)
                .ldc_i4(3)
                .ldc_i4(1)
                .ldc_i4(scale)
                .newobj(ctor);
            to_string(f, e);
            e.ret();
        });
        assert_eq!(text_of(value, Result_::Decimal), want, "scale {scale}");
    }
    for (flags, want) in [
        (0x8001_0000_u32 as i32, "-0.5"),
        (0x1_0001, "!ArgumentException"),
    ] {
        let value = f.run(TypeSig::STRING, |f, e| {
            let ctor = f.method(D::CtorBits);
            let int = f.token_of(SystemType::Int32);
            let bits = e.declare_local(TypeSig::SzArray(Box::new(TypeSig::INT32)));
            e.ldc_i4(4).newarr(int).stloc(bits);
            for (index, part) in [5, 0, 0, flags].into_iter().enumerate() {
                e.ldloc(bits)
                    .ldc_i4(index as i32)
                    .ldc_i4(part)
                    .op(OpCode::Stelem_I4);
            }
            e.ldloc(bits).newobj(ctor);
            to_string(f, e);
            e.ret();
        });
        assert_eq!(text_of(value, Result_::Decimal), want, "flags {flags:#x}");
    }
}

#[test]
fn a_literal_from_a_static_field_and_a_boxed_decimal() {
    let mut f = Fixture::new();
    // decimal.One + 0.5m, boxed and rendered through string.Concat(object).
    let value = f.run(TypeSig::STRING, |f, e| {
        let one = f.field(WellKnownField::Decimal(DecimalField::One));
        let add = f.method(D::op_Addition);
        let ty = f.token_of(SystemType::Decimal);
        let concat = f.method(hao::prelude::well_known::StringMethod::ConcatObj);
        e.ldsfld(one);
        push(f, e, "0.50");
        e.call(add).box_(ty).call(concat).ret();
    });
    assert_eq!(value.ok(), Some(Value::Str("1.50".into())));
    // A decimal local starts at zero, and equal numbers of different scales
    // are equal.
    let value = f.run(TypeSig::BOOL, |f, e| {
        let decimal = f.ty(SystemType::Decimal);
        let ty = f.token_of(SystemType::Decimal);
        let equal = f.method(D::op_Equality);
        let local = e.declare_local(decimal);
        e.ldloca(local).initobj(ty);
        e.ldloc(local);
        push(f, e, "0.000");
        e.call(equal).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
    assert_eq!(
        Value::Bcl(BclValue::Decimal(Decimal::from_str("1.0").unwrap())),
        Value::Bcl(BclValue::Decimal(Decimal::from_str("1.00").unwrap()))
    );
}
