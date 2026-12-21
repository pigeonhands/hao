//! Integer, floating-point and `Boolean` `Parse`/`TryParse`/`ToString`, and
//! `Char` helpers.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{
    BooleanMethod, ByteMethod, CharMethod, DoubleMethod, Int16Method, Int32Method, Int64Method,
    SByteMethod, SingleMethod, UInt16Method, UInt32Method, UInt64Method,
};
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

#[test]
fn the_narrower_integer_widths_parse_and_format() {
    let mut module = module();

    // Int16/UInt16/SByte parse, overflow-aware, and hex ToString at each width.
    let body = hao::managed_body! {
        module: &mut module,
        import {
            ParseShort = Int16Method::Parse;
            ParseUShort = UInt16Method::Parse;
            ParseSByte = SByteMethod::Parse;
            instance ShortHex = Int16Method::ToStringFormat;
        }
        result: string,
        body {
            let a: i16 = ParseShort(str "-32768");    // short.MinValue
            let b: u16 = ParseUShort(str "65535");    // ushort.MaxValue
            let c: i8 = ParseSByte(str "-128");       // sbyte.MinValue
            let sum: i32 = a + b;
            let sum: i32 = sum + c;                    // -32768 + 65535 - 128 = 32639
            let n: i16 = -1;
            if sum == a {
                return null;
            }
            return n.ShortHex(str "X4");               // "FFFF" (16-bit two's complement)
        },
    }
    .unwrap();
    assert_eq!(run(body), text("FFFF"));

    // A value outside the narrow range throws OverflowException -> abandons.
    let overflow = hao::managed_body! {
        module: &mut module,
        import { ParseShort = Int16Method::Parse; }
        result: i32,
        body { return ParseShort(str "40000"); },      // > short.MaxValue
    }
    .unwrap();
    assert_eq!(run(overflow), None);

    // UInt64 keeps its full width on the stack as an I64.
    let big = hao::managed_body! {
        module: &mut module,
        import {
            ParseULong = UInt64Method::Parse;
            TryParseULong = UInt64Method::TryParse;
        }
        result: i64,
        body {
            let n: u64 = 0;
            let zero: u64 = 0;
            let ok: i32 = TryParseULong(str "18446744073709551615", out n); // ulong.MaxValue
            let fallback: i32 = TryParseULong(str "nope", out zero);         // zero stays 0, ok=0
            return n;                                   // bits of ulong.MaxValue as i64 = -1
        },
    }
    .unwrap();
    assert_eq!(run(big), Some(Value::I64(-1)));
}

#[test]
fn doubles_parse_format_and_classify() {
    let mut module = module();

    // Parse a decimal, round-trip it through ToString.
    let round_trip = hao::managed_body! {
        module: &mut module,
        import {
            ParseD = DoubleMethod::Parse;
            instance DToString = DoubleMethod::ToString;
        }
        result: string,
        body {
            let x: f64 = ParseD(str "  -1.5 ");
            return x.DToString();
        },
    }
    .unwrap();
    assert_eq!(run(round_trip), text("-1.5"));

    // Fixed-point format.
    let fixed = hao::managed_body! {
        module: &mut module,
        import {
            ParseD = DoubleMethod::Parse;
            instance DFormat = DoubleMethod::ToStringFormat;
        }
        result: string,
        body {
            let x: f64 = ParseD(str "3.14159");
            return x.DFormat(str "F2");
        },
    }
    .unwrap();
    assert_eq!(run(fixed), text("3.14"));

    // IsNaN on a parsed NaN.
    let is_nan = hao::managed_body! {
        module: &mut module,
        import {
            ParseD = DoubleMethod::Parse;
            IsNaN = DoubleMethod::IsNaN;
        }
        result: bool,
        body {
            let x: f64 = ParseD(str "NaN");
            return IsNaN(x);
        },
    }
    .unwrap();
    assert_eq!(run(is_nan), Some(Value::I32(1)));

    // Single narrows precision: 0.1f is not exactly 0.1.
    let single = hao::managed_body! {
        module: &mut module,
        import {
            ParseS = SingleMethod::Parse;
            IsFinite = SingleMethod::IsFinite;
        }
        result: bool,
        body {
            let x: f32 = ParseS(str "0.1");
            return IsFinite(x);
        },
    }
    .unwrap();
    assert_eq!(run(single), Some(Value::I32(1)));
}

#[test]
fn booleans_parse_and_format() {
    let mut module = module();

    let parsed = hao::managed_body! {
        module: &mut module,
        import {
            ParseB = BooleanMethod::Parse;
            instance BToString = BooleanMethod::ToString;
        }
        result: string,
        body {
            let b: bool = ParseB(str "  TRUE ");
            return b.BToString();
        },
    }
    .unwrap();
    assert_eq!(run(parsed), text("True"));

    // TryParse of a non-bool fails and leaves the out false.
    let try_bad = hao::managed_body! {
        module: &mut module,
        import { TryParseB = BooleanMethod::TryParse; }
        result: i32,
        body {
            let out: bool = 1;
            let ok: i32 = TryParseB(str "maybe", out out);
            return ok;                 // 0
        },
    }
    .unwrap();
    assert_eq!(run(try_bad), Some(Value::I32(0)));
}

#[test]
fn char_control_surrogates_and_utf32() {
    let mut module = module();

    // IsControl is exact for every unit; a surrogate pair round-trips through
    // ConvertToUtf32/ConvertFromUtf32.
    let body = hao::managed_body! {
        module: &mut module,
        import {
            IsControl = CharMethod::IsControl;
            IsHigh = CharMethod::IsHighSurrogate;
            ToUtf32 = CharMethod::ConvertToUtf32;
            FromUtf32 = CharMethod::ConvertFromUtf32;
        }
        result: string,
        body {
            let ctrl: i32 = IsControl(const 0x1B);           // ESC -> 1
            let high: i32 = IsHigh(const 0xD83D);            // 1
            let cp: i32 = ToUtf32(const 0xD83D, const 0xDE00); // U+1F600
            let flags: i32 = ctrl + high;
            if flags == ctrl {
                return null;
            }
            return FromUtf32(cp);                            // "😀"
        },
    }
    .unwrap();
    assert_eq!(run(body), text("😀"));

    // Punctuation vs symbol by the ASCII category tables.
    let punct = hao::managed_body! {
        module: &mut module,
        import {
            IsPunct = CharMethod::IsPunctuation;
            IsSymbol = CharMethod::IsSymbol;
        }
        result: i32,
        body {
            let comma: i32 = IsPunct(const ',' as i32);      // 1
            let plus: i32 = IsSymbol(const '+' as i32);      // 1
            let comma_sym: i32 = IsSymbol(const ',' as i32); // 0
            let sum: i32 = comma + plus;
            let total: i32 = sum + comma_sym;
            return total;                                    // 2
        },
    }
    .unwrap();
    assert_eq!(run(punct), Some(Value::I32(2)));
}

#[test]
fn float_text_bails_where_it_could_differ_from_dotnet() {
    let mut module = module();

    // A `Single` prints its own shortest digits, not its `double` widening's.
    let single = hao::managed_body! {
        module: &mut module,
        import {
            ParseS = SingleMethod::Parse;
            instance SToString = SingleMethod::ToString;
        }
        result: string,
        body {
            let x: f32 = ParseS(str "0.1");
            return x.SToString();
        },
    }
    .unwrap();
    assert_eq!(run(single), text("0.1"));

    // .NET writes 1E+20 with an exponent: not modeled.
    let large = hao::managed_body! {
        module: &mut module,
        import {
            ParseD = DoubleMethod::Parse;
            instance DToString = DoubleMethod::ToString;
        }
        result: string,
        body {
            let x: f64 = ParseD(str "1e20");
            return x.DToString();
        },
    }
    .unwrap();
    assert_eq!(run(large), None);

    // A NaN's sign bit depends on how the runtime made it.
    let nan_sign = hao::managed_body! {
        module: &mut module,
        import {
            ParseD = DoubleMethod::Parse;
            IsNegative = DoubleMethod::IsNegative;
        }
        result: bool,
        body {
            let x: f64 = ParseD(str "NaN");
            return IsNegative(x);
        },
    }
    .unwrap();
    assert_eq!(run(nan_sign), None);

    // Thousands separators aren't modeled; a malformed number fails.
    let thousands = hao::managed_body! {
        module: &mut module,
        import { TryParseD = DoubleMethod::TryParse; }
        result: i32,
        body {
            let x: f64 = 0.0;
            return TryParseD(str "1,000", out x);
        },
    }
    .unwrap();
    assert_eq!(run(thousands), None);
    let malformed = hao::managed_body! {
        module: &mut module,
        import { TryParseD = DoubleMethod::TryParse; }
        result: i32,
        body {
            let x: f64 = 0.0;
            return TryParseD(str "1.5e", out x);
        },
    }
    .unwrap();
    assert_eq!(run(malformed), Some(Value::I32(0)));
}
