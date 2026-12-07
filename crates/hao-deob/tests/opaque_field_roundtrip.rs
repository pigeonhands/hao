//! Round-trips hao-obf's field-dependent opaque predicates -> hao-deob: inject a
//! guard that reads a cctor-initialized static field, then deobfuscate and confirm
//! the field load is folded to its constant, the guard resolved, and the junk and
//! field read gone — value preserved.

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::opaque_field::OpaqueFieldPredicates;
use hao_obf::Obfuscator;

const VALUE: i32 = 7;

/// `static int Get() => 7;`
fn module_with_method() -> Module {
    let mut module = Module::new("Og", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Og", "Holder").unwrap();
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
fn deobfuscates_field_opaque_predicate() {
    let mut module = module_with_method();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaqueFieldPredicates::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: a field-keyed guard fronts the method.
    let obf = get_body(&module);
    assert_eq!(obf.instructions[0].opcode, OpCode::Ldsfld);
    assert!(
        has_opcode(&obf, OpCode::Brtrue),
        "hao-obf should inject a guard"
    );

    // Deobfuscate: the readonly field load folds to its constant, the guard
    // resolves, and the junk block drops.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        !has_opcode(&deob, OpCode::Brtrue),
        "the guard should be resolved away"
    );
    assert!(
        !has_opcode(&deob, OpCode::Ldsfld),
        "the guard field read should be folded away"
    );
    assert!(holds_i4(&deob, VALUE), "the value should be preserved");
}
