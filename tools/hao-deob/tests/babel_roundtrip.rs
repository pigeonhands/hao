//! Babel.NET's V1 string decrypter (`Decrypt(string, int)` = per-char `c ^ k`) is
//! reversed by hao-deob executing it: build that decrypter, add the Babel marker
//! type, then deobfuscate and confirm the plaintext comes back and the call goes.

use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;

const SECRET: &str = "babel protected text";
const KEY: i32 = 0x3b;

fn encode(plain: &str, key: i32) -> String {
    plain
        .chars()
        .map(|c| char::from_u32((c as u32) ^ key as u32).unwrap())
        .collect()
}

/// `static string Decrypt(string s, int k)` XORing each char with `k`, a
/// `static string Get() => Decrypt("<encoded>", KEY)`, and a `BabelAttribute`
/// marker type.
fn obfuscated_module() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let to_chars = m
        .import_well_known_method(StringMethod::ToCharArray)
        .unwrap();
    let new_str = m.import_well_known_method(StringMethod::NewChars).unwrap();

    // Babel marker type (detection keys on its presence).
    m.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "BabelAttribute",
        Some(object.clone()),
    ));

    let prog = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));

    let decrypt = prog.add_method(
        Method::public_static(
            "Decrypt",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let c = e.declare_local(TypeSig::sz_array(TypeSig::CHAR));
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let check = e.label();
            e.ldarg(0);
            e.callvirt(to_chars);
            e.stloc(c);
            e.ldc_i4(0);
            e.stloc(i);
            e.branch(OpCode::Br, check);
            e.mark(body);
            e.ldloc(c);
            e.ldloc(i);
            e.ldloc(c);
            e.ldloc(i);
            e.op(OpCode::Ldelem_U2);
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.op(OpCode::Conv_U2);
            e.op(OpCode::Stelem_I2);
            e.ldloc(i);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(i);
            e.mark(check);
            e.ldloc(i);
            e.ldloc(c);
            e.op(OpCode::Ldlen);
            e.op(OpCode::Conv_I4);
            e.branch(OpCode::Blt, body);
            e.ldloc(c);
            e.newobj(new_str);
            e.ret();
        })),
    );

    prog.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::STRING, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr(encode(SECRET, KEY));
                e.ldc_i4(KEY);
                e.emit(Instruction::call(decrypt));
                e.ret();
            }),
        ),
    );
    m
}

#[test]
fn deobfuscates_babel_v1_string_decrypter() {
    let module = hao_deob::deobfuscate(obfuscated_module()).unwrap();
    let get = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Get")
        .unwrap();
    let body = get.get().body.clone().unwrap();
    assert!(
        body.instructions
            .iter()
            .any(|i| matches!(&i.operand, Operand::String(s) if s == SECRET)),
        "the decrypted plaintext should be inlined"
    );
    assert!(
        !body
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt)),
        "the decrypter call should be gone"
    );
}
