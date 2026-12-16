//! A resource-keyed string decrypter (Babel V2-style) is reversed end-to-end:
//! the decrypter reads its key byte from an embedded manifest resource, which
//! hao-deob supplies to the VM from the module's own resources. Confirms the
//! resource provider wires through `passes`/`constants::decrypt`.

use hao::dotnet::entries::{Entry, ManifestResource, ResourceData};
use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::{AssemblyMethod, StreamMethod, StringMethod, SystemType};
use hao::prelude::*;

const SECRET: &str = "resource keyed secret";
const MASK: u8 = 0x5c;

fn encode(plain: &str, mask: u8) -> String {
    plain
        .chars()
        .map(|c| char::from_u32((c as u32) ^ mask as u32).unwrap())
        .collect()
}

/// `static string Decrypt(string s)` whose key byte comes from the embedded
/// resource `"key"`, `static string Get() => Decrypt("<encoded>")`, a `"key"`
/// resource holding `[MASK]`, and a `BabelAttribute` marker type.
fn obfuscated_module() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let to_chars = m
        .import_well_known_method(StringMethod::ToCharArray)
        .unwrap();
    let new_str = m.import_well_known_method(StringMethod::NewChars).unwrap();
    let get_exec = m
        .import_well_known_method(AssemblyMethod::GetExecutingAssembly)
        .unwrap();
    let get_stream = m
        .import_well_known_method(AssemblyMethod::GetManifestResourceStream)
        .unwrap();
    let read_byte = m.import_well_known_method(StreamMethod::ReadByte).unwrap();

    // Embedded resource holding the key byte.
    m.resources.push(Entry::new(ManifestResource {
        name: "key".into(),
        data: ResourceData::Embedded(vec![MASK]),
        ..Default::default()
    }));

    // Babel marker type.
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

    // static string Decrypt(string s) {
    //   int mask = Assembly.GetExecutingAssembly()
    //       .GetManifestResourceStream("key").ReadByte();
    //   char[] c = s.ToCharArray();
    //   for (int i = 0; i < c.Length; i++) c[i] = (char)(c[i] ^ mask);
    //   return new string(c);
    // }
    let decrypt = prog.add_method(
        Method::public_static(
            "Decrypt",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
        )
        .with_body(Emitter::build(|e| {
            let mask = e.declare_local(TypeSig::INT32);
            let c = e.declare_local(TypeSig::sz_array(TypeSig::CHAR));
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let check = e.label();
            e.emit(Instruction::call(get_exec));
            e.ldstr("key");
            e.callvirt(get_stream);
            e.callvirt(read_byte);
            e.stloc(mask);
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
            e.ldloc(mask);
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
                e.ldstr(encode(SECRET, MASK));
                e.emit(Instruction::call(decrypt));
                e.ret();
            }),
        ),
    );
    m
}

#[test]
fn deobfuscates_resource_keyed_decrypter() {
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
        "the resource-keyed plaintext should be inlined"
    );
    assert!(
        !body
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt)),
        "the decrypter call should be gone"
    );
}
