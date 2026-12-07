//! Agile.NET's self-contained string decrypter is reversed by hao-deob executing
//! it (no cipher reimplementation): build the old-style `Decrypt(string)` that
//! XORs each char with `0xFF`, stamp the SecureTeam marker, then deobfuscate and
//! confirm the plaintext literal comes back and the decrypter call is gone.

use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor};
use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;

const SECRET: &str = "hidden agile string";

/// The Agile.NET old-style key is the single byte 0xFF.
fn encode(plain: &str) -> String {
    plain
        .chars()
        .map(|c| char::from_u32((c as u32) ^ 0xFF).unwrap())
        .collect()
}

/// `static string Decrypt(string)` XORing each char with 0xFF, `static string
/// Get() => Decrypt("<encoded>")`, stamped with the Agile.NET/CliSecure marker.
fn obfuscated_module() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let to_chars = m
        .import_well_known_method(StringMethod::ToCharArray)
        .unwrap();
    let new_str = m.import_well_known_method(StringMethod::NewChars).unwrap();

    // Marker: SecureTeam.Attributes.ObfuscatedByCliSecureAttribute on the assembly.
    let attr = m.add_type(TypeDef::new(
        TypeAttributes::Public,
        "SecureTeam.Attributes",
        "ObfuscatedByCliSecureAttribute",
        Some(object.clone()),
    ));
    let attr_ctor = attr.add_method(Method::new(
        MethodFlags::Public | MethodFlags::SpecialName | MethodFlags::RTSpecialName,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![]),
    ));
    m.assembly
        .as_ref()
        .unwrap()
        .get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(
            CustomAttributeCtor::Method(attr_ctor),
        ));

    let prog = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));

    // static string Decrypt(string s) {
    //   char[] c = s.ToCharArray();
    //   for (int i = 0; i < c.Length; i++) c[i] = (char)(c[i] ^ 0xFF);
    //   return new string(c);
    // }
    let decrypt = prog.add_method(
        Method::public_static(
            "Decrypt",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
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
            e.ldc_i4(0xFF);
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

    // static string Get() => Decrypt("<encoded>");
    prog.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::STRING, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr(encode(SECRET));
                e.emit(Instruction::call(decrypt));
                e.ret();
            }),
        ),
    );
    m
}

#[test]
fn deobfuscates_agile_net_string_decrypter() {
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
