//! `Math`, `Convert`, `BitConverter` and `BitOperations`: each call reads its
//! operands by the overload's declared types, and bails where .NET throws.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{
    BitConverterMethod, BitOperationsMethod, ConvertMethod, MathMethod, StringMethod,
};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::{FloatWidth, Value};

fn module() -> Module {
    Module::new("N", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: &MethodBody, args: &[Value]) -> Option<Value> {
    eval(body, args)
}

fn f64(v: f64) -> Value {
    Value::F64(v, FloatWidth::R8)
}

#[test]
fn max_of_uints_compares_unsigned() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Max = MathMethod::MaxU32; }
        params(a: u32, b: u32),
        result: u32,
        body { return Max(a, b); },
    }
    .unwrap();
    // uint.MaxValue is -1 on the stack; a signed compare would pick 1.
    assert_eq!(
        run(&body, &[Value::I32(-1), Value::I32(1)]),
        Some(Value::I32(-1))
    );
}

#[test]
fn max_of_doubles_propagates_nan_and_bails_on_signed_zeros() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Max = MathMethod::MaxF64; }
        params(a: f64, b: f64),
        result: f64,
        body { return Max(a, b); },
    }
    .unwrap();
    match run(&body, &[f64(f64::NAN), f64(1.0)]) {
        Some(Value::F64(v, _)) => assert!(v.is_nan()),
        other => panic!("expected NaN, got {other:?}"),
    }
    assert_eq!(run(&body, &[f64(1.0), f64(2.0)]), Some(f64(2.0)));
    // .NET Framework and .NET Core disagree on Max(0.0, -0.0).
    assert_eq!(run(&body, &[f64(0.0), f64(-0.0)]), None);
}

#[test]
fn round_clamp_and_div_rem() {
    let mut module = module();
    let round = hao::managed_body! {
        module: &mut module,
        import {
            Round = MathMethod::RoundDigitsMode;
            Clamp = MathMethod::ClampF64;
        }
        params(x: f64),
        result: f64,
        body {
            // MidpointRounding.AwayFromZero
            let r: f64 = Round(x, const 2, const 1);
            let lo: f64 = 0.0;
            let hi: f64 = 0.125;
            return Clamp(r, lo, hi);
        },
    }
    .unwrap();
    assert_eq!(run(&round, &[f64(0.0625)]), Some(f64(0.06)));
    assert_eq!(run(&round, &[f64(0.5)]), Some(f64(0.125)));

    let div_rem = hao::managed_body! {
        module: &mut module,
        import { DivRem = MathMethod::DivRemI32; }
        params(a: i32, b: i32),
        result: i32,
        body {
            let rem: i32 = 0;
            let quot: i32 = DivRem(a, b, out rem);
            let scaled: i32 = quot * 100;
            let total: i32 = scaled + rem;
            return total;
        },
    }
    .unwrap();
    assert_eq!(
        run(&div_rem, &[Value::I32(-17), Value::I32(5)]),
        Some(Value::I32(-302))
    );
    // DivideByZeroException
    assert_eq!(run(&div_rem, &[Value::I32(1), Value::I32(0)]), None);
}

#[test]
fn convert_from_double_rounds_half_to_even() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { ToInt32 = ConvertMethod::ToInt32F64; }
        params(x: f64),
        result: i32,
        body { return ToInt32(x); },
    }
    .unwrap();
    assert_eq!(run(&body, &[f64(2.5)]), Some(Value::I32(2)));
    assert_eq!(run(&body, &[f64(3.5)]), Some(Value::I32(4)));
    assert_eq!(run(&body, &[f64(-2.5)]), Some(Value::I32(-2)));
    // OverflowException
    assert_eq!(run(&body, &[f64(2147483647.5)]), None);
    assert_eq!(run(&body, &[f64(f64::NAN)]), None);
}

#[test]
fn convert_between_bases() {
    let mut module = module();
    let parse = hao::managed_body! {
        module: &mut module,
        import { ToInt32 = ConvertMethod::ToInt32Base; }
        params(text: string),
        result: i32,
        body { return ToInt32(text, const 16); },
    }
    .unwrap();
    let text = |s: &str| Value::Str(s.into());
    assert_eq!(run(&parse, &[text("ffffffff")]), Some(Value::I32(-1)));
    assert_eq!(run(&parse, &[text("0x1F")]), Some(Value::I32(31)));
    // A sign outside base 10 throws ArgumentException; spaces FormatException.
    assert_eq!(run(&parse, &[text("-1F")]), None);
    assert_eq!(run(&parse, &[text(" 1F")]), None);

    let format = hao::managed_body! {
        module: &mut module,
        import { ToString = ConvertMethod::ToStringBase; }
        params(n: i32, base: i32),
        result: string,
        body { return ToString(n, base); },
    }
    .unwrap();
    assert_eq!(
        run(&format, &[Value::I32(10), Value::I32(2)]),
        Some(text("1010"))
    );
    assert_eq!(
        run(&format, &[Value::I32(-1), Value::I32(16)]),
        Some(text("ffffffff"))
    );
    assert_eq!(
        run(&format, &[Value::I32(-1), Value::I32(10)]),
        Some(text("-1"))
    );
}

#[test]
fn convert_checks_ranges_and_reads_text() {
    let mut module = module();
    let to_byte = hao::managed_body! {
        module: &mut module,
        import { ToByte = ConvertMethod::ToByteI32; }
        params(n: i32),
        result: i32,
        body { return ToByte(n); },
    }
    .unwrap();
    assert_eq!(run(&to_byte, &[Value::I32(255)]), Some(Value::I32(255)));
    assert_eq!(run(&to_byte, &[Value::I32(256)]), None);

    let text = hao::managed_body! {
        module: &mut module,
        import {
            ToBoolean = ConvertMethod::ToBooleanStr;
            ToInt32 = ConvertMethod::ToInt32Str;
            ToChar = ConvertMethod::ToCharI32;
        }
        result: i32,
        body {
            let yes: i32 = ToBoolean(str " TRUE\0");     // 1
            let zero: i32 = ToInt32(null);               // a null string is 0
            let a: i32 = ToChar(const 65);               // 'A'
            let sum: i32 = yes + zero;
            let total: i32 = sum + a;
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(&text, &[]), Some(Value::I32(66)));
}

#[test]
fn convert_to_float_and_narrower_integers() {
    let mut module = module();

    // ToDouble(string) parses under the invariant culture.
    let to_double = hao::managed_body! {
        module: &mut module,
        import { ToDouble = ConvertMethod::ToDoubleStr; }
        result: f64,
        body { return ToDouble(str " -2.5 "); },
    }
    .unwrap();
    assert_eq!(run(&to_double, &[]), Some(f64(-2.5)));

    // ToSingle(double) narrows through f32, tagging the result r4.
    let to_single = hao::managed_body! {
        module: &mut module,
        import { ToSingle = ConvertMethod::ToSingleF64; }
        params(x: f64),
        result: f32,
        body { return ToSingle(x); },
    }
    .unwrap();
    assert_eq!(
        run(&to_single, &[Value::F64(0.5, FloatWidth::R8)]),
        Some(Value::F64(0.5, FloatWidth::R4))
    );

    // ToInt16 overflows beyond short.MaxValue.
    let to_short = hao::managed_body! {
        module: &mut module,
        import { ToInt16 = ConvertMethod::ToInt16I32; }
        params(n: i32),
        result: i32,
        body { return ToInt16(n); },
    }
    .unwrap();
    assert_eq!(
        run(&to_short, &[Value::I32(-32768)]),
        Some(Value::I32(-32768))
    );
    assert_eq!(run(&to_short, &[Value::I32(40000)]), None);

    // ToChar(string) accepts a single-unit string.
    let to_char = hao::managed_body! {
        module: &mut module,
        import { ToChar = ConvertMethod::ToCharStr; }
        result: i32,
        body { return ToChar(str "Z"); },      // 90
    }
    .unwrap();
    assert_eq!(run(&to_char, &[]), Some(Value::I32(90)));
}

#[test]
fn convert_base64_ranges_and_char_arrays() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            ToBase64 = ConvertMethod::ToBase64StringRange;
            FromChars = ConvertMethod::FromBase64CharArray;
            ToBase64All = ConvertMethod::ToBase64String;
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let bytes: [u8] = array(4);
            bytes[0] = 0x41;
            bytes[1] = 0x42;
            bytes[2] = 0x43;
            bytes[3] = 0x44;
            let middle: string = ToBase64(bytes, const 1, const 2);   // "QkM="
            let chars: [char] = array(6);
            chars[0] = 120; // 'x'
            chars[1] = 81; // 'Q'
            chars[2] = 107; // 'k'
            chars[3] = 77; // 'M'
            chars[4] = 61; // '='
            chars[5] = 121; // 'y'
            let decoded: [u8] = FromChars(chars, const 1, const 4);  // "BC"
            let again: string = ToBase64All(decoded);                 // "QkM="
            return Concat(middle, again);
        },
    }
    .unwrap();
    assert_eq!(run(&body, &[]), Some(Value::Str("QkM=QkM=".into())));

    // A range past the end of the array throws.
    let past_end = hao::managed_body! {
        module: &mut module,
        import { ToBase64 = ConvertMethod::ToBase64StringRange; }
        result: string,
        body {
            let bytes: [u8] = array(2);
            return ToBase64(bytes, const 1, const 2);
        },
    }
    .unwrap();
    assert_eq!(run(&past_end, &[]), None);
}

#[test]
fn bit_converter_round_trips_little_endian_bytes() {
    let mut module = module();
    let parts = hao::managed_body! {
        module: &mut module,
        import {
            GetBytes = BitConverterMethod::GetBytesI16;
            ToUInt16 = BitConverterMethod::ToUInt16;
        }
        result: i32,
        body {
            let bytes: [u8] = GetBytes(const -2);
            return ToUInt16(bytes, const 0);
        },
    }
    .unwrap();
    assert_eq!(run(&parts, &[]), Some(Value::I32(65534)));

    let hex = hao::managed_body! {
        module: &mut module,
        import {
            GetBytes = BitConverterMethod::GetBytesI16;
            Hex = BitConverterMethod::ToStringBytes;
        }
        result: string,
        body {
            let bytes: [u8] = GetBytes(const -2);
            return Hex(bytes);
        },
    }
    .unwrap();
    assert_eq!(run(&hex, &[]), Some(Value::Str("FE-FF".into())));

    let bits = hao::managed_body! {
        module: &mut module,
        import { Bits = BitConverterMethod::DoubleToInt64Bits; }
        result: i64,
        body {
            let one: f64 = 1.0;
            return Bits(one);
        },
    }
    .unwrap();
    assert_eq!(run(&bits, &[]), Some(Value::I64(0x3FF0_0000_0000_0000)));
}

#[test]
fn bit_operations_on_uint() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            PopCount = BitOperationsMethod::PopCount;
            Lzc = BitOperationsMethod::LeadingZeroCount;
            Log2 = BitOperationsMethod::Log2;
            RotateLeft = BitOperationsMethod::RotateLeft;
        }
        params(x: u32),
        result: i32,
        body {
            let pop: i32 = PopCount(x);              // 0x80000003 → 3
            let lzc: i32 = Lzc(x);                   // 0
            let log: i32 = Log2(x);                  // 31
            let rot: u32 = RotateLeft(x, const 1);   // 0x00000007
            let a: i32 = pop * 1000;
            let b: i32 = log * 10;
            let sum: i32 = a + b;
            let sum: i32 = sum + lzc;
            let total: i32 = sum + rot;
            return total;
        },
    }
    .unwrap();
    assert_eq!(
        run(&body, &[Value::I32(0x8000_0003u32 as i32)]),
        Some(Value::I32(3317))
    );
}
