//! `String` and `StringBuilder` members: splitting, joining, composite
//! formatting, searching, editing, and UTF-16 indexing.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{StringBuilderMethod, StringMethod, SystemTextType};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

fn text(s: &str) -> Option<Value> {
    Some(Value::Str(s.into()))
}

#[test]
fn split_with_options_then_join() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            instance SplitChar = StringMethod::SplitChar;
            Join = StringMethod::JoinStrings;
        }
        result: string,
        body {
            let csv: string = "a,,b, c ";
            // RemoveEmptyEntries | TrimEntries
            let parts: [string] = csv.SplitChar(const ',' as i32, const 3);
            return Join(str "|", parts);
        },
    }
    .unwrap();
    assert_eq!(run(body), text("a|b|c"));
}

#[test]
fn split_on_white_space_and_by_string() {
    let mut module = module();
    let words = hao::managed_body! {
        module: &mut module,
        import {
            instance SplitChars = StringMethod::SplitChars;
            Join = StringMethod::JoinCharStrings;
        }
        result: string,
        body {
            let line: string = "one  two\tthree";
            let parts: [string] = line.SplitChars(null);    // white space
            return Join(const ',' as i32, parts);
        },
    }
    .unwrap();
    assert_eq!(run(words), text("one,,two,three"));

    let by_string = hao::managed_body! {
        module: &mut module,
        import {
            instance SplitString = StringMethod::SplitString;
            Join = StringMethod::JoinStrings;
        }
        result: string,
        body {
            let line: string = "a::b:c::";
            let parts: [string] = line.SplitString(str "::", const 0);
            return Join(str "/", parts);
        },
    }
    .unwrap();
    assert_eq!(run(by_string), text("a/b:c/"));
}

#[test]
fn composite_format_with_alignment() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Format = StringMethod::FormatObj3; }
        result: string,
        body {
            let a: string = "x";
            let b: string = "yy";
            let none: object = null;
            return Format(str "{0}-{1,4}|{2,-3}|{{}}", a, b, none);
        },
    }
    .unwrap();
    assert_eq!(run(body), text("x-  yy|   |{}"));
}

#[test]
fn formatting_a_boxed_value_renders_it_by_its_type() {
    // The same bits, boxed as an int, a char and a bool, render as each type
    // does: the box keeps the type it was boxed as.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Format = StringMethod::FormatObj3; }
        result: string,
        body {
            let n: i32 = 65;
            let c: char = 65;
            let t: bool = 1;
            return Format(str "{0} {1} {2}", box n, box c, box t);
        },
    }
    .unwrap();
    assert_eq!(run(body), text("65 A True"));
}

#[test]
fn pad_insert_remove_and_trim() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            instance PadLeft = StringMethod::PadLeftChar;
            instance Insert = StringMethod::Insert;
            instance Remove = StringMethod::RemoveRange;
            instance TrimEnd = StringMethod::TrimEndChar;
        }
        result: string,
        body {
            let s: string = "abc..";
            let s: string = s.TrimEnd(const '.' as i32);           // "abc"
            let s: string = s.PadLeft(const 5, const '*' as i32);   // "**abc"
            let s: string = s.Insert(const 2, str "-");             // "**-abc"
            return s.Remove(const 0, const 2);                      // "-abc"
        },
    }
    .unwrap();
    assert_eq!(run(body), text("-abc"));
}

#[test]
fn searches_by_char_string_and_comparison() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            instance IndexOfChar = StringMethod::IndexOfChar;
            instance IndexOfStr = StringMethod::IndexOfStr;
            instance LastIndexOfChar = StringMethod::LastIndexOfChar;
            instance StartsWith = StringMethod::StartsWithComparison;
        }
        result: i32,
        body {
            let s: string = "Hello, World";
            let first_o: i32 = s.IndexOfChar(const 'o' as i32);        // 4
            let world: i32 = s.IndexOfStr(str "World");                 // 7
            let last_o: i32 = s.LastIndexOfChar(const 'o' as i32);     // 8
            // StringComparison.OrdinalIgnoreCase
            let starts: i32 = s.StartsWith(str "hello", const 5);       // 1
            let tens: i32 = world * 10;
            let hundreds: i32 = last_o * 100;
            let thousands: i32 = starts * 1000;
            let sum: i32 = first_o + tens;
            let sum: i32 = sum + hundreds;
            let total: i32 = sum + thousands;
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(1874)));
}

#[test]
fn culture_search_on_text_culture_rules_treat_specially_abandons_the_run() {
    // .NET Framework's linguistic comparison weights '-' specially, and ICU
    // ignores control characters, so `IndexOf(string)` there isn't ordinal.
    // `Contains` is always ordinal.
    let mut module = module();
    let culture = hao::managed_body! {
        module: &mut module,
        import { instance IndexOfStr = StringMethod::IndexOfStr; }
        result: i32,
        body {
            let s: string = "co-op";
            return s.IndexOfStr(str "op");
        },
    }
    .unwrap();
    assert_eq!(run(culture), None);

    let ordinal = hao::managed_body! {
        module: &mut module,
        import { instance Contains = StringMethod::ContainsStr; }
        result: bool,
        body {
            let s: string = "co-op";
            return s.Contains(str "-op");
        },
    }
    .unwrap();
    assert_eq!(run(ordinal), Some(Value::I32(1)));
}

#[test]
fn indices_count_utf16_code_units() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            instance Substring = StringMethod::SubstringI32;
            instance GetLength = StringMethod::GetLength;
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let s: string = "\u{1F600}ab";          // a surrogate pair, then "ab"
            let n: i32 = s.GetLength();             // 4
            let tail: string = s.Substring(const 2);
            if n == n {
                return Concat(tail, tail);
            }
            return null;
        },
    }
    .unwrap();
    assert_eq!(run(body), text("abab"));

    // Half a surrogate pair is a string like any other, as on the CLR.
    let split_pair = hao::managed_body! {
        module: &mut module,
        import { instance Substring = StringMethod::SubstringI32; }
        result: string,
        body {
            let s: string = "\u{1F600}ab";
            return s.Substring(const 1);            // the low half, then "ab"
        },
    }
    .unwrap();
    let low_half = run(split_pair).unwrap();
    let Value::Str(low_half_text) = &low_half else {
        panic!("not a string: {low_half:?}");
    };
    assert_eq!(
        low_half_text.units(),
        [0xDE00, u16::from(b'a'), u16::from(b'b')]
    );
    assert_eq!(low_half_text.to_string(), None);
    // `ldstr` takes text, so a lone surrogate isn't inlined.
    assert_eq!(low_half.load_instruction(), None);

    // Splitting the pair and joining the halves gives the original back.
    let rejoined = hao::managed_body! {
        module: &mut module,
        import {
            instance SubstringLen = StringMethod::SubstringLen;
            instance Substring = StringMethod::SubstringI32;
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let s: string = "\u{1F600}ab";
            let high: string = s.SubstringLen(const 0, const 1);
            let rest: string = s.Substring(const 1);
            return Concat(high, rest);
        },
    }
    .unwrap();
    assert_eq!(run(rejoined), text("\u{1F600}ab"));
}

#[test]
fn string_builder_holds_split_surrogate_pairs() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class SystemTextType::StringBuilder {
                StringBuilderMethod::New, StringBuilderMethod::AppendChar,
                StringBuilderMethod::ToStringRange, StringBuilderMethod::ToString,
            }
            instance GetChars = StringMethod::GetChars;
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let s: string = "\u{1F600}";
            let high: char = s.GetChars(const 0);
            let low: char = s.GetChars(const 1);
            let sb: StringBuilder = new StringBuilder();
            _ = sb.AppendChar(high);                       // the high half alone
            let alone: string = sb.ToString();
            _ = sb.AppendChar(low);                        // completes the pair
            let second: string = sb.ToStringRange(const 1, const 1);
            return Concat(alone, second);
        },
    }
    .unwrap();
    assert_eq!(run(body), text("\u{1F600}"));
}

#[test]
fn string_builder_overloads_and_edits() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class SystemTextType::StringBuilder {
                StringBuilderMethod::New, StringBuilderMethod::AppendBool,
                StringBuilderMethod::AppendCharRepeat, StringBuilderMethod::AppendFormat,
                StringBuilderMethod::Replace, StringBuilderMethod::InsertStr,
                StringBuilderMethod::Remove, StringBuilderMethod::SetChars,
                StringBuilderMethod::GetLength, StringBuilderMethod::ToStringRange,
                StringBuilderMethod::ToString,
            }
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let sb: StringBuilder = new StringBuilder();
            _ = sb.AppendBool(const 1);                       // "True"
            _ = sb.AppendCharRepeat(const '-' as i32, const 3); // "True---"
            _ = sb.AppendFormat(str "[{0}]", str "x");        // "True---[x]"
            _ = sb.Replace(str "-", str "=");                 // "True===[x]"
            _ = sb.InsertStr(const 0, str "<");               // "<True===[x]"
            _ = sb.Remove(const 1, const 4);                  // "<===[x]"
            sb.SetChars(const 0, const '>' as i32);           // ">===[x]"
            let middle: string = sb.ToStringRange(const 1, const 3);
            let whole: string = sb.ToString();
            return Concat(whole, middle);
        },
    }
    .unwrap();
    assert_eq!(run(body), text(">===[x]==="));
}

#[test]
fn interpolation_renders_each_hole_by_its_generic_type() {
    // $"{'A'}{true}{uint.MaxValue}": all three are an I32 on the stack, so the
    // `AppendFormatted<T>` instantiation decides the text. C# initializes the
    // handler struct in place (`ldloca` + `call .ctor`), so this is plain IL.
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::PrimitiveType;
    use hao::prelude::well_known::DefaultInterpolatedStringHandlerMethod as H;

    let mut module = module();
    let mut import = |m: H, method_args: &[TypeSig]| {
        module
            .import_well_known_method_generic(m, &[], method_args)
            .unwrap()
    };
    let ctor = import(H::New, &[]);
    let append_char = import(H::AppendFormattedT, &[TypeSig::CHAR]);
    let append_bool = import(H::AppendFormattedT, &[TypeSig::BOOL]);
    let append_uint = import(
        H::AppendFormattedT,
        &[TypeSig::Primitive(PrimitiveType::U4)],
    );
    let finish = import(H::ToStringAndClear, &[]);
    let handler_type = module
        .import_well_known_type(hao::prelude::well_known::SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler)
        .unwrap();
    let body = Emitter::build(|e| {
        let h = e.declare_local(TypeSig::value_type(handler_type));
        e.ldloca(h).ldc_i4(0).ldc_i4(3).call(ctor);
        e.ldloca(h).ldc_i4('A' as i32).call(append_char);
        e.ldloca(h).ldc_i4(1).call(append_bool);
        e.ldloca(h).ldc_i4(-1).call(append_uint);
        e.ldloca(h).call(finish).ret();
    });
    assert_eq!(run(body), text("ATrue4294967295"));
}

#[test]
fn interpolating_a_string_hole_folds() {
    // $"[{s}]" with `string s = "hi"`: C# calls `AppendFormatted(string)` for a
    // string hole. The reference is built as the compiler emits it, by name and
    // signature, so recognizing it depends on the catalog listing that overload.
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::MethodSig;
    use hao::prelude::well_known::{
        DefaultInterpolatedStringHandlerMethod as H, SystemRuntimeCompilerServicesType,
    };

    let mut module = module();
    let ctor = module.import_well_known_method(H::New).unwrap();
    let literal = module.import_well_known_method(H::AppendLiteral).unwrap();
    let finish = module
        .import_well_known_method(H::ToStringAndClear)
        .unwrap();
    let handler_type = module
        .import_well_known_type(SystemRuntimeCompilerServicesType::DefaultInterpolatedStringHandler)
        .unwrap();
    let append_string = module
        .import_method_on(
            &handler_type,
            "AppendFormatted",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    assert_eq!(
        append_string.well_known_method(),
        Some(H::AppendFormattedStr.into())
    );
    let body = Emitter::build(|e| {
        let h = e.declare_local(TypeSig::value_type(handler_type));
        e.ldloca(h).ldc_i4(2).ldc_i4(1).call(ctor);
        e.ldloca(h).ldstr("[").call(literal.clone());
        e.ldloca(h).ldstr("hi").call(append_string);
        e.ldloca(h).ldstr("]").call(literal);
        e.ldloca(h).call(finish).ret();
    });
    assert_eq!(run(body), text("[hi]"));
}
