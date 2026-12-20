//! End-to-end test of ConfuserEx-style constant/string decryption on a
//! hao-emitted fixture: a static buffer filled by a `.cctor`, read back by a
//! non-generic string decrypter, with the plaintext never a literal. After
//! forcing the ConfuserEx strategy, the decrypter calls become string literals.
//!
//! The result is itself the semantic check: the buffer is `"HelloWorld"`, so
//! `Dec(0,5)`/`Dec(5,5)` must fold to exactly `"Hello"`/`"World"`.

use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::{ConsoleMethod, EncodingMethod, SystemType};
use hao::prelude::*;

fn field_tok(field: &hao::dotnet::entries::Entry<hao::dotnet::entries::Field>) -> Operand {
    Operand::Token(field.clone().into())
}

/// A console program that prints `Dec(0,5)` and `Dec(5,5)`, where `Dec` reads a
/// static byte buffer a `.cctor` fills with `"HelloWorld"` and `Encoding.UTF8`-
/// decodes a slice — a ConfuserEx-style (non-generic) string decrypter.
fn program() -> Module {
    let mut module = Module::new("Cst", ModuleKind::Console, TargetRuntime::NetCore(9));
    let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
    let write_line = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let get_utf8 = module
        .import_well_known_method(EncodingMethod::GetUtf8)
        .unwrap();
    let get_string_part = module
        .import_well_known_method(EncodingMethod::GetStringPart)
        .unwrap();

    let holder = module.add_static_class("Cst", "Holder").unwrap();
    // Internal, as a protector's buffer is: no other assembly can rewrite it.
    let buffer = holder.add_field(Field::new(
        FieldFlags::Assembly | FieldFlags::Static,
        "Buffer",
        FieldSig {
            ty: TypeSig::SzArray(Box::new(TypeSig::Primitive(PrimitiveType::U1))),
        },
    ));

    // static Holder() { Buffer = new byte[10]; Buffer[i] = "HelloWorld"[i]; }
    let data = b"HelloWorld";
    let mut cctor = vec![
        Instruction::ldc_i4(data.len() as i32),
        Instruction::newarr(byte_ty.clone()),
        Instruction::new(OpCode::Stsfld, field_tok(&buffer)),
    ];
    for (i, &b) in data.iter().enumerate() {
        cctor.push(Instruction::new(OpCode::Ldsfld, field_tok(&buffer)));
        cctor.push(Instruction::ldc_i4(i as i32));
        cctor.push(Instruction::ldc_i4(b as i32));
        cctor.push(Instruction::simple(OpCode::Stelem_I1));
    }
    cctor.push(Instruction::simple(OpCode::Ret));
    // Hand-built (not `Method::new_cctor()`): this reproduces real ConfuserEx
    // output, whose `.cctor` is `private` — the hao-standard cctor is not.
    holder.add_method(
        Method::new(
            MethodFlags::Private
                | MethodFlags::Static
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".cctor",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(MethodBody {
            instructions: cctor,
            ..Default::default()
        }),
    );

    // static string Dec(int start, int len) => Encoding.UTF8.GetString(Buffer, start, len);
    let dec = holder.add_method(
        Method::public_static(
            "Dec",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::call(get_utf8),
                Instruction::new(OpCode::Ldsfld, field_tok(&buffer)),
                Instruction::ldarg(0),
                Instruction::ldarg(1),
                Instruction::callvirt(get_string_part),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );

    // static void Main() { WriteLine(Dec(0,5)); WriteLine(Dec(5,5)); }
    let program = module.add_static_class("Cst", "Program").unwrap();
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            MethodBody {
                instructions: vec![
                    Instruction::ldc_i4(0),
                    Instruction::ldc_i4(5),
                    Instruction::call(dec.clone()),
                    Instruction::call(write_line.clone()),
                    Instruction::ldc_i4(5),
                    Instruction::ldc_i4(5),
                    Instruction::call(dec),
                    Instruction::call(write_line),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            },
        ),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn decrypts_constant_strings() {
    // Force ConfuserEx (the fixture carries no marker) so constant decryption runs.
    let clean = hao_deob::Pipeline::new()
        .force(hao_deob::ConfuserEx)
        .run(program())
        .unwrap();
    let reloaded = Module::from_bytes(&clean.write().unwrap()).unwrap();
    let main = reloaded.find_method("Cst.Program", "Main").unwrap();
    let main = main.get();
    let body = main.body.as_ref().unwrap();

    let strings: Vec<&str> = body
        .instructions
        .iter()
        .filter_map(|i| match &i.operand {
            Operand::String(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        strings.contains(&"Hello") && strings.contains(&"World"),
        "decrypter calls should be folded to the literals, got {strings:?}"
    );
    // Only the two WriteLine calls remain (the two Dec calls are gone).
    let calls = body
        .instructions
        .iter()
        .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt))
        .count();
    assert_eq!(calls, 2, "the Dec calls should be inlined away");
}
