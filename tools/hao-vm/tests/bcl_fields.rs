//! Static fields of the BCL: a well-known one (`String.Empty`, `IntPtr.Zero`,
//! …) has its value, any other reads as unknown, and neither keeps a method
//! from running. `Environment.NewLine` comes from the environment host.

use hao::dotnet::entries::well_known::{BitConverterField, IntPtrField, StringField};
use hao::dotnet::il::{Emitter, MethodBody, OpCode};
use hao::prelude::well_known::{EnvironmentMethod, StringBuilderMethod, StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::{DefaultIntrinsics, EnvProvider, Host, Run, StaticStore, Value, VmOptions};

fn module() -> Module {
    Module::new("F", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

#[test]
fn well_known_fields_have_their_values() {
    let mut module = module();
    let empty = module.import_well_known_field(StringField::Empty).unwrap();
    let little = module
        .import_well_known_field(BitConverterField::IsLittleEndian)
        .unwrap();
    let zero = module.import_well_known_field(IntPtrField::Zero).unwrap();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    // return BitConverter.IsLittleEndian && IntPtr.Zero == 0 ? string.Empty + "le" : "be";
    let body: MethodBody = Emitter::build(move |e| {
        let big = e.label();
        e.ldsfld(little).branch(OpCode::Brfalse, big);
        e.ldsfld(zero).branch(OpCode::Brtrue, big);
        e.ldsfld(empty).ldstr("le").call(concat).ret();
        e.mark(big);
        e.ldstr("be").ret();
    });
    // A pure evaluation: no static store is needed for these.
    assert_eq!(eval(&body, &[]), Some(Value::Str("le".into())));
}

#[test]
fn another_bcl_static_reads_as_unknown() {
    let mut module = module();
    // Referencing a member of `Console` first adds the type reference.
    module
        .import_well_known_method(hao::prelude::well_known::ConsoleMethod::WriteLine)
        .unwrap();
    let out = module
        .import_field(
            SystemType::Console,
            "Out",
            FieldSig {
                ty: TypeSig::OBJECT,
            },
        )
        .unwrap();
    // Reading `Console.Out` no longer keeps the method from running.
    let body: MethodBody = Emitter::build(move |e| {
        e.ldsfld(out).op(OpCode::Pop);
        e.ldc_i4(7).ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
}

struct Windows;
impl EnvProvider for Windows {
    fn new_line(&self) -> String {
        "\r\n".into()
    }
}

#[test]
fn new_line_comes_from_the_environment() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            NewLine = EnvironmentMethod::GetNewLine;
            class hao::prelude::well_known::SystemTextType::StringBuilder {
                StringBuilderMethod::New, StringBuilderMethod::AppendLineStr,
                StringBuilderMethod::ToString,
            }
            Concat = StringMethod::Concat2;
        }
        result: string,
        body {
            let sb: StringBuilder = new StringBuilder();
            _ = sb.AppendLineStr(str "a");
            let text: string = sb.ToString();
            let nl: string = NewLine();
            return Concat(text, nl);
        },
    }
    .unwrap();
    let holder = module.add_static_class("F", "H").unwrap();
    let method = holder.add_method(
        Method::public_static("Lines", MethodSig::new_static(TypeSig::STRING, vec![]))
            .with_body(body),
    );
    let run = |opts| {
        Run::method(&method)
            .statics(&mut StaticStore::new())
            .options(opts)
            .explained()
            .ok()
    };
    assert_eq!(run(VmOptions::default()), Some(Value::Str("a\n\n".into())));
    let windows = Windows;
    let opts = VmOptions {
        host: Host {
            intrinsics: &DefaultIntrinsics::default().with_env(&windows),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    assert_eq!(run(opts), Some(Value::Str("a\r\n\r\n".into())));
}
