//! hao-obf's field-dependent opaque predicates vs hao-deob, best-effort.
//!
//! The guard field `HaoGuard::K` is seeded in a `.cctor` from a runtime BCL call
//! (`Environment.ProcessorCount | 1`), so a constant propagation that runs the
//! `.cctor` cannot recover it and the guard cannot be resolved — by design. The
//! obf is never shaped to be foldable. What this asserts:
//!
//! 1. hao-obf injected a field-keyed guard (`ldsfld; brtrue`).
//! 2. The guard is genuinely runtime-seeded (the module calls `get_ProcessorCount`).
//! 3. The original value survives the prologue, and hao-deob stays sound (the
//!    value is still present after best-effort deob).

use hao::dotnet::il::{Const, MemberToken, OpCode, Operand};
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

/// Whether any method in the module calls `get_ProcessorCount` — evidence the
/// guard field is seeded from an un-evaluable runtime value.
fn module_seeds_from_processor_count(module: &Module) -> bool {
    module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions.iter().any(|i| {
                matches!(&i.operand, Operand::Token(MemberToken::MemberRef(r))
                    if r.get().name == "get_ProcessorCount")
            })
        })
    })
}

#[test]
fn field_opaque_predicate_is_runtime_seeded_and_deob_stays_sound() {
    let mut module = module_with_method();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaqueFieldPredicates::new())
        .obfuscate(&mut module)
        .unwrap();

    // 1 + 2. A field-keyed guard fronts the method, seeded from a runtime call.
    let obf = get_body(&module);
    assert_eq!(
        obf.instructions[0].opcode,
        OpCode::Ldsfld,
        "guard reads a field"
    );
    assert!(
        has_opcode(&obf, OpCode::Brtrue),
        "hao-obf should inject a guard"
    );
    assert!(
        module_seeds_from_processor_count(&module),
        "the guard field must be seeded from a runtime BCL call"
    );
    assert!(
        holds_i4(&obf, VALUE),
        "the original value survives the prologue"
    );

    // 3. hao-deob is sound: it cannot resolve the runtime-seeded guard, but it
    //    must not corrupt the method — the value is preserved.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        holds_i4(&deob, VALUE),
        "the value must be preserved through best-effort deob"
    );
}
