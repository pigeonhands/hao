//! hao-obf's opaque-predicates protection vs hao-deob, best-effort.
//!
//! hao-obf builds its guard on a runtime integer (`Environment.ProcessorCount`,
//! an un-evaluable BCL call), so a static constant-fold *cannot* prove the
//! branch and the dead block cannot be dropped — by design. The obf is never
//! shaped to be resolvable. What this asserts:
//!
//! 1. hao-obf injected a guard whose predicate is genuinely runtime-sourced (a
//!    conditional branch plus a `call` to `get_ProcessorCount`, not a literal).
//! 2. The original code survives the prologue (the value is still there).
//! 3. hao-deob is sound: it runs without error and does not corrupt the method —
//!    the value is still present afterward, whether or not the guard remained.
//!
//! Runtime correctness of the strengthened predicate (that the guarded method
//! still runs and returns the original value) is proven by execution in
//! hao-obf's `real_sample` test, not here.

use hao::dotnet::il::{Const, MemberToken, OpCode, Operand};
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

fn has_guard_branch(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions
        .iter()
        .any(|i| matches!(i.opcode, OpCode::Brtrue | OpCode::Brfalse))
}

/// Whether the body calls a method named `get_ProcessorCount` — evidence the
/// predicate is sourced from an un-evaluable runtime value, not a literal.
fn calls_processor_count(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| {
        matches!(&i.operand, Operand::Token(MemberToken::MemberRef(r))
            if r.get().name == "get_ProcessorCount")
    })
}

fn holds_i4(body: &hao::dotnet::il::MethodBody, value: i32) -> bool {
    body.instructions
        .iter()
        .any(|i| i.const_value() == Some(Const::I4(value)))
}

#[test]
fn opaque_predicate_is_runtime_sourced_and_deob_stays_sound() {
    let mut module = module_with_method();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaquePredicates::new())
        .obfuscate(&mut module)
        .unwrap();

    // 1 + 2. hao-obf injected a runtime-sourced guard and left the original code.
    let obf = get_body(&module);
    assert!(
        has_guard_branch(&obf),
        "hao-obf should inject a guard branch"
    );
    assert!(
        calls_processor_count(&obf),
        "the predicate must be sourced from a runtime BCL call, not a literal"
    );
    assert!(
        holds_i4(&obf, VALUE),
        "the original value survives the prologue"
    );

    // 3. hao-deob is sound: best-effort (it cannot resolve a runtime predicate),
    //    but it must not corrupt the method — the value is still present.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        holds_i4(&deob, VALUE),
        "the value must be preserved through best-effort deob"
    );
}
