//! `Double`/`Single` `ToString` and `TryParse` checked against the installed
//! .NET runtime: each case is a method returning a string, run both under
//! `dotnet` and in the VM. Where the VM gives an answer it must be .NET's;
//! where it can't be sure it bails. Skipped when `dotnet` isn't installed.

use hao::dotnet::il::{Instruction, MethodBody, Operand};
use hao::prelude::well_known::{
    BitConverterMethod, ConsoleMethod, DoubleMethod, Int32Method, Int64Method, SingleMethod,
};
use hao::prelude::*;
use hao::testing::{dotnet_available, run_under_dotnet};
use hao_vm::interp::eval;
use hao_vm::value::Value;

/// What a case computes.
enum Case {
    /// `value.ToString(format)` of a `double`.
    FormatDouble(f64, &'static str),
    /// `value.ToString(format)` of a `float`.
    FormatSingle(f32, &'static str),
    /// `double.TryParse(text, out d) ? BitConverter.DoubleToInt64Bits(d) : "fail"`.
    ParseDouble(&'static str),
    /// The `float` form, through `SingleToInt32Bits`.
    ParseSingle(&'static str),
    /// `double.TryParse(text, styles, null, out d)`, as `ParseDouble`.
    ParseDoubleStyles(&'static str, i32),
}

fn cases() -> Vec<Case> {
    let doubles = [
        0.0,
        -0.0,
        1.5,
        -2.5,
        0.1,
        1.0 / 3.0,
        0.125,
        0.375,
        -0.005,
        12345678.9,
        1e14,
        1e15,
        1e16,
        1e17,
        123456789012345.67,
        1.2345678901234567e16,
        9.999999999999998e16,
        1e-4,
        1e-5,
        0.000123456,
        9.99e-5,
        5e-324,
        f64::MAX,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let singles = [
        0.1f32,
        1.5,
        -0.0,
        0.125,
        1.0 / 3.0,
        1e8,
        123456789.0,
        1e9,
        16777217.0,
        1e-4,
        9.9e-5,
        3.4e38,
    ];
    let texts = [
        "1.5",
        " 1.5 ",
        "\t1\n",
        "1e3",
        "1E+03",
        ".5",
        "5.",
        ".",
        "-0",
        "+1.5",
        "-.5",
        "0.1",
        "1.0000000000000002",
        "123456789012345678901234567890",
        "4.9406564584124654e-324",
        "2.4703282292062328e-324",
        "3.4028236e38",
        "1.7976931348623159e308",
        "1e400",
        "-1e400",
        "1e-400",
        "Infinity",
        "-Infinity",
        "  +Infinity ",
        "infinity",
        "NaN",
        "-nan",
        "+NaN",
        "inf",
        "\u{221e}",
        "1,000",
        "0x10",
        "1_0",
        "",
        " ",
        "\u{a0}1.5",
        "1.5\0",
        "1.5\0 ",
        "(1)",
        "1.5e",
        "1e+",
        "e5",
        "1-",
        "$1",
        "1.2.3",
        "--1",
    ];
    let mut cases = Vec::new();
    for v in doubles {
        for format in ["", "G", "R", "F", "F0", "F2", "F10", "F20", "E2", "N"] {
            cases.push(Case::FormatDouble(v, format));
        }
    }
    for v in singles {
        for format in ["", "R", "F2", "F10"] {
            cases.push(Case::FormatSingle(v, format));
        }
    }
    for text in texts {
        cases.push(Case::ParseDouble(text));
        cases.push(Case::ParseSingle(text));
    }
    // NumberStyles: None, Integer, Float, AllowDecimalPoint, Any.
    for styles in [0x0, 0x7, 0xA7, 0x20, 0x1FF] {
        for text in ["1.5", " 1", "-1", "1e3", "Infinity", " NaN", "1,000"] {
            cases.push(Case::ParseDoubleStyles(text, styles));
        }
    }
    cases
}

/// Imports and emits each case's body.
struct Builder<'m> {
    module: &'m mut Module,
}

impl Builder<'_> {
    fn import(
        &mut self,
        method: impl Into<hao::prelude::well_known::WellKnownMethod>,
    ) -> MemberToken {
        self.module.import_well_known_method(method.into()).unwrap()
    }

    fn body(&mut self, case: &Case) -> MethodBody {
        match *case {
            Case::FormatDouble(v, format) => {
                let to_string = self.import(DoubleMethod::ToStringFormat);
                Emitter::build(|e| {
                    let x = e.declare_local(TypeSig::FLOAT64);
                    e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(v)))
                        .stloc(x)
                        .ldloca(x)
                        .ldstr(format)
                        .call(to_string)
                        .ret();
                })
            }
            Case::FormatSingle(v, format) => {
                let to_string = self.import(SingleMethod::ToStringFormat);
                Emitter::build(|e| {
                    let x = e.declare_local(TypeSig::FLOAT32);
                    e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(v)))
                        .stloc(x)
                        .ldloca(x)
                        .ldstr(format)
                        .call(to_string)
                        .ret();
                })
            }
            Case::ParseDouble(text) => {
                let try_parse = self.import(DoubleMethod::TryParse);
                self.parse_body(text, None, try_parse, true)
            }
            Case::ParseSingle(text) => {
                let try_parse = self.import(SingleMethod::TryParse);
                self.parse_body(text, None, try_parse, false)
            }
            Case::ParseDoubleStyles(text, styles) => {
                let try_parse = self.import(DoubleMethod::TryParseStyles);
                self.parse_body(text, Some(styles), try_parse, true)
            }
        }
    }

    fn parse_body(
        &mut self,
        text: &str,
        styles: Option<i32>,
        try_parse: MemberToken,
        double: bool,
    ) -> MethodBody {
        let (bits, to_string, value_type, bits_type) = if double {
            (
                self.import(BitConverterMethod::DoubleToInt64Bits),
                self.import(Int64Method::ToString),
                TypeSig::FLOAT64,
                TypeSig::INT64,
            )
        } else {
            (
                self.import(BitConverterMethod::SingleToInt32Bits),
                self.import(Int32Method::ToString),
                TypeSig::FLOAT32,
                TypeSig::INT32,
            )
        };
        let text = text.to_owned();
        Emitter::build(|e| {
            let value = e.declare_local(value_type);
            let raw = e.declare_local(bits_type);
            let failed = e.label();
            e.ldstr(text);
            if let Some(styles) = styles {
                e.ldc_i4(styles).ldnull();
            }
            e.ldloca(value).call(try_parse);
            e.branch(OpCode::Brfalse, failed);
            e.ldloc(value)
                .call(bits)
                .stloc(raw)
                .ldloca(raw)
                .call(to_string)
                .ret();
            e.mark(failed);
            e.ldstr("fail").ret();
        })
    }
}

#[test]
fn float_text_agrees_with_dotnet_wherever_the_vm_answers() {
    if !dotnet_available() {
        eprintln!("skipping: dotnet not installed");
        return;
    }
    // The VM formats and parses as the invariant culture does.
    std::env::set_var("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1");

    let cases = cases();
    let mut module = Module::new("FloatText", ModuleKind::Console, TargetRuntime::NetCore(9));
    let write_line = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let program = module.add_static_class("FloatText", "Program").unwrap();
    let mut bodies = Vec::new();
    let mut methods = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let body = Builder {
            module: &mut module,
        }
        .body(case);
        methods.push(
            program.add_method(
                Method::public_static(
                    format!("Case{index}"),
                    MethodSig::new_static(TypeSig::STRING, vec![]),
                )
                .with_body(body.clone()),
            ),
        );
        bodies.push(body);
    }
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                for method in &methods {
                    e.call(method.clone()).call(write_line.clone());
                }
                e.ret();
            }),
        ),
    );
    module.entry_point = Some(main);

    let output = run_under_dotnet(&module.write().unwrap(), "FloatText").unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let expected: Vec<&str> = stdout.lines().collect();
    assert_eq!(expected.len(), cases.len());

    let mut wrong = Vec::new();
    let mut answered = 0;
    for ((body, dotnet), index) in bodies.iter().zip(&expected).zip(0..) {
        match eval(body, &[]) {
            Some(Value::Str(vm)) => {
                answered += 1;
                if vm != *dotnet {
                    wrong.push(format!("case {index}: vm {vm:?}, .NET {dotnet:?}"));
                }
            }
            None => {}
            other => wrong.push(format!("case {index}: vm {other:?}, .NET {dotnet:?}")),
        }
    }
    eprintln!("answered {answered} of {}", cases.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Most cases are decided: the bails are the formats and texts not modeled.
    assert!(
        answered * 10 >= cases.len() * 7,
        "only {answered} of {} cases answered",
        cases.len()
    );
}
