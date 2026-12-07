//! Round-trips hao-obf's opaque-predicates protection -> hao-deob: inject an
//! always-true guard and a junk block, then deobfuscate and confirm the guard is
//! resolved away and the junk block removed, with the value preserved.

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::opaque::OpaquePredicates;
use hao_obf::Obfuscator;

const VALUE: i32 = 42;

/// `static int Get() => 42;`
fn module_with_method() -> Module {
    let mut module = Module::new("Op", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Op", "Holder").unwrap();
    holder.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(VALUE);
                e.ret();
            }),
        ),
    );
    module
}

fn get_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Get")
        .expect("Get exists")
        .get()
        .body
        .clone()
        .expect("Get has a body")
}

fn has_opcode(body: &hao::dotnet::il::MethodBody, opcode: OpCode) -> bool {
    body.instructions.iter().any(|i| i.opcode == opcode)
}

fn holds_i4(body: &hao::dotnet::il::MethodBody, value: i32) -> bool {
    body.instructions
        .iter()
        .any(|i| i.const_value() == Some(Const::I4(value)))
}

#[test]
fn deobfuscates_opaque_predicate() {
    let mut module = module_with_method();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaquePredicates::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: a guard branch now fronts the method.
    let obf = get_body(&module);
    assert!(
        has_opcode(&obf, OpCode::Brtrue),
        "hao-obf should inject a guard"
    );

    // Deobfuscate: the always-true predicate resolves and the junk block is
    // dropped — no conditional guard remains, and the value is intact.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        !has_opcode(&deob, OpCode::Brtrue),
        "the opaque guard should be resolved away"
    );
    assert!(
        !has_opcode(&deob, OpCode::Or),
        "the dead predicate computation should be gone"
    );
    assert!(holds_i4(&deob, VALUE), "the value should be preserved");
}
