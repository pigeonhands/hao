//! A detected marker obfuscator with a pure static string decrypter is reversed
//! by hao-deob executing the decrypter (no cipher reimplementation): build a
//! Xenocode-shaped `Decrypt(string, int)` (ToCharArray → per-char XOR → new
//! string), encode a literal, then deobfuscate and confirm the plaintext is back.

use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor};
use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;

const SECRET: &str = "hello secret world";
const KEY: i32 = 0x5a;

fn encode(plain: &str, key: i32) -> String {
    plain
        .chars()
        .map(|c| char::from_u32((c as u32) ^ key as u32).unwrap())
        .collect()
}

/// A module with `static string Decrypt(string, int)` (XOR each char with the
/// key) and `static string Get() => Decrypt("<encoded>", KEY)`, stamped with the
/// Xenocode marker.
fn obfuscated_module() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let to_chars = m
        .import_well_known_method(StringMethod::ToCharArray)
        .unwrap();
    let new_str = m.import_well_known_method(StringMethod::NewChars).unwrap();

    // Marker: a `ProcessedByXenocodeAttribute` on the assembly.
    let attr = m.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Xenocode",
        "ProcessedByXenocodeAttribute",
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

    // static string Decrypt(string s, int key) {
    //   char[] c = s.ToCharArray();
    //   for (int i = 0; i < c.Length; i++) c[i] = (char)(c[i] ^ key);
    //   return new string(c);
    // }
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
            e.ldloc(c); // array (for stelem)
            e.ldloc(i); // index
            e.ldloc(c);
            e.ldloc(i);
            e.op(OpCode::Ldelem_U2); // c[i]
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.op(OpCode::Conv_U2);
            e.op(OpCode::Stelem_I2); // c[i] = (char)(c[i] ^ key)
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

    // static string Get() => Decrypt("<encoded>", KEY);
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
fn reports_detection_and_counts_via_events() {
    use hao_deob::{Detection, Pipeline, ProgressEvent};

    let mut detected: Vec<(String, Detection)> = Vec::new();
    let mut strings = 0usize;
    let _clean = Pipeline::with_builtins()
        .run_with(obfuscated_module(), &mut |e: &ProgressEvent<'_>| match e {
            ProgressEvent::Detected { name, confidence } => {
                detected.push((name.to_string(), *confidence));
            }
            ProgressEvent::StringsDecrypted { count } => strings += count,
            _ => {}
        })
        .unwrap();

    assert!(
        detected
            .iter()
            .any(|(n, c)| n == "Xenocode" && *c == Detection::Certain),
        "Xenocode should be reported as detected: {detected:?}"
    );
    assert!(strings >= 1, "should report at least one decrypted string");
}

#[test]
fn deobfuscates_static_string_decrypter() {
    let module = hao_deob::deobfuscate(obfuscated_module()).unwrap();
    let get = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Get")
        .unwrap();
    let body = get.get().body.clone().unwrap();
    // The decrypter call folded to the plaintext literal.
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
