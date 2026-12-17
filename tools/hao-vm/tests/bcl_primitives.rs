//! Integer `Parse`/`TryParse`/`ToString(format)` and `Char` helpers.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{ByteMethod, CharMethod, Int32Method, Int64Method, UInt32Method};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("P", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

fn text(s: &str) -> Option<Value> {
    Some(Value::Str(s.into()))
}

#[test]
fn try_parse_writes_the_out_local_and_reports_success() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            TryParse = Int32Method::TryParse;
            TryParseByte = ByteMethod::TryParse;
        }
        result: i32,
        body {
            let n: i32 = 99;
            let bad: i32 = 99;
            let small: u8 = 99;
            let ok: i32 = TryParse(str "  -17 ", out n);         // n = -17
            let failed: i32 = TryParse(str "12a", out bad);       // bad = 0
            let overflow: i32 = TryParseByte(str "256", out small); // small = 0
            let tens: i32 = n * 10;
            let sum: i32 = tens + ok;
            let sum: i32 = sum + failed;
            let sum: i32 = sum + overflow;
            let sum: i32 = sum + bad;
            let total: i32 = sum + small;
            return total;                                         // -170 + 1
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(-169)));
}

#[test]
fn parse_with_number_styles_and_unsigned_widths() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            ParseStyles = Int32Method::ParseStyles;
            ParseUInt = UInt32Method::Parse;
        }
        result: i32,
        body {
            // NumberStyles.HexNumber = 0x203.
            let hex: i32 = ParseStyles(str "FFFFFFFE", const 0x203);   // -2
            let big: u32 = ParseUInt(str "4294967295");                // uint.MaxValue
            let total: i32 = hex + big;                                // -2 + (-1 as bits)
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(-3)));

    let long = hao::managed_body! {
        module: &mut module,
        import { ParseLong = Int64Method::Parse; }
        result: i64,
        body { return ParseLong(str "-9000000000"); },
    }
    .unwrap();
    assert_eq!(run(long), Some(Value::I64(-9_000_000_000)));
}

#[test]
fn a_failed_parse_abandons_the_run() {
    // The CLR throws FormatException.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Parse = Int32Method::Parse; }
        result: i32,
        body { return Parse(str "seven"); },
    }
    .unwrap();
    assert_eq!(run(body), None);
}

#[test]
fn to_string_with_standard_formats() {
    let mut module = module();
    let hex = hao::managed_body! {
        module: &mut module,
        import { instance ToFormat = Int32Method::ToStringFormat; }
        result: string,
        body {
            let n: i32 = -1;
            return n.ToFormat(str "X8");
        },
    }
    .unwrap();
    assert_eq!(run(hex), text("FFFFFFFF"));

    let padded = hao::managed_body! {
        module: &mut module,
        import { instance ToFormat = Int32Method::ToStringFormat; }
        result: string,
        body {
            let n: i32 = 42;
            return n.ToFormat(str "D5");
        },
    }
    .unwrap();
    assert_eq!(run(padded), text("00042"));

    let unsigned = hao::managed_body! {
        module: &mut module,
        import {
            ParseUInt = UInt32Method::Parse;
            instance UIntToString = UInt32Method::ToString;
        }
        result: string,
        body {
            let n: u32 = ParseUInt(str "3000000000");
            return n.UIntToString();
        },
    }
    .unwrap();
    assert_eq!(run(unsigned), text("3000000000"));

    // "N0" groups digits by culture: not modeled.
    let grouped = hao::managed_body! {
        module: &mut module,
        import { instance ToFormat = Int32Method::ToStringFormat; }
        result: string,
        body {
            let n: i32 = 1000;
            return n.ToFormat(str "N0");
        },
    }
    .unwrap();
    assert_eq!(run(grouped), None);
}

#[test]
fn char_classification_case_and_to_string() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            IsDigit = CharMethod::IsDigit;
            IsLetter = CharMethod::IsLetter;
            IsWhiteSpace = CharMethod::IsWhiteSpace;
            ToUpper = CharMethod::ToUpper;
            instance CharToString = CharMethod::ToString;
        }
        result: string,
        body {
            let seven: i32 = IsDigit(const '7' as i32);
            let not_letter: i32 = IsLetter(str "a1", const 1);
            let nbsp: i32 = IsWhiteSpace(const 0xA0);
            let upper: char = ToUpper(const 'q' as i32);
            let flags: i32 = seven + not_letter;
            let flags: i32 = flags + nbsp;            // 1 + 0 + 1
            let shown: string = upper.CharToString();
            if flags == seven {
                return null;
            }
            return shown;
        },
    }
    .unwrap();
    assert_eq!(run(body), text("Q"));
}

#[test]
fn non_ascii_classification_abandons_the_run() {
    // `Char.IsDigit` is Unicode category Nd, which isn't modeled past ASCII.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { IsDigit = CharMethod::IsDigit; }
        result: bool,
        body { return IsDigit(const 0x0663); },   // ARABIC-INDIC DIGIT THREE
    }
    .unwrap();
    assert_eq!(run(body), None);
}
