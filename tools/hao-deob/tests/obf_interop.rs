//! hao-obf and hao-vm validate each other: obfuscate a module with hao-obf's
//! Constants protection, then interpret the injected string decoder with the
//! hao-vm engine and confirm it recovers the original literal — a round-trip
//! built entirely in memory (no sample file).

use hao::dotnet::il::{MemberToken, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::constants::Constants;
use hao_obf::Obfuscator;
use hao_vm::{eval_with_statics, StaticStore, Value};

const SECRET: &str = "hello secret world";

/// A console-less module whose `Main` just loads one string literal.
fn module_with_secret() -> Module {
    let mut m = Module::new("Secret", ModuleKind::Console, TargetRuntime::NetCore(9));
    m.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr(SECRET);
            e.op(OpCode::Pop);
            e.ret();
        })),
    );
    m.entry_point = Some(main);
    m
}

#[test]
fn vm_interprets_hao_obf_string_decoder() {
    let mut module = module_with_secret();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(Constants::new())
        .obfuscate(&mut module)
        .unwrap();

    // The plaintext literal is gone, replaced by `ldstr <encoded>; call Decode`.
    let plain_gone = !module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(&i.operand, Operand::String(s) if s == SECRET))
        })
    });
    assert!(plain_gone, "hao-obf should have removed the plaintext");

    // Find that `ldstr <encoded>; call Decode` pair and interpret the decoder.
    let mut recovered = None;
    for m in module.all_methods() {
        let mg = m.get();
        let Some(body) = mg.body.as_ref() else {
            continue;
        };
        for pair in body.instructions.windows(2) {
            let (Operand::String(encoded), OpCode::Call | OpCode::Callvirt) =
                (&pair[0].operand, &pair[1].opcode)
            else {
                continue;
            };
            let Operand::Token(MemberToken::Method(decode)) = &pair[1].operand else {
                continue;
            };
            let decode = decode.get();
            let Some(decode_body) = decode.body.as_ref() else {
                continue;
            };
            if let Some(Value::Str(s)) = eval_with_statics(
                decode_body,
                &[Value::Str(encoded.as_str().into())],
                &mut StaticStore::new(),
            ) {
                recovered = s.to_string();
            }
        }
    }
    assert_eq!(recovered.as_deref(), Some(SECRET));
}
