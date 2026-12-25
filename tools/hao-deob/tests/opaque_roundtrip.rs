//! hao-obf's opaque-predicates protection vs hao-deob.
//!
//! hao-obf builds its guard on a runtime integer (`Environment.ProcessorCount`),
//! so the value can't be evaluated. The branch is still decided: each form
//! holds for every integer, which its lowest bit shows. What this asserts, for
//! every form the generator picks from:
//!
//! 1. hao-obf injected a guard whose predicate is runtime-sourced (a
//!    conditional branch plus a `call` to `get_ProcessorCount`, not a literal).
//! 2. hao-deob removes the branch, the junk behind it and the call, and leaves
//!    the original code.
//!
//! That the guarded method still runs and returns the original value is proven
//! by execution in hao-obf's `real_sample` test, not here.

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

/// The predicate's form is picked by the seed; these pick each at least once.
const SEEDS: std::ops::Range<u64> = 0..16;

#[test]
fn an_opaque_predicate_over_a_runtime_value_is_removed() {
    let mut forms = std::collections::HashSet::new();
    for seed in SEEDS {
        let mut module = module_with_method();
        Obfuscator::new()
            .with_seed(seed)
            .add_protection(OpaquePredicates::new())
            .obfuscate(&mut module)
            .unwrap();
        let obf = get_body(&module);
        assert!(has_guard_branch(&obf), "seed {seed}: no guard branch");
        assert!(
            calls_processor_count(&obf),
            "seed {seed}: the predicate must be sourced from a runtime call"
        );
        assert!(holds_i4(&obf, VALUE), "seed {seed}: the value is gone");
        let guard = obf
            .instructions
            .iter()
            .position(|i| matches!(i.opcode, OpCode::Brtrue | OpCode::Brfalse))
            .unwrap();
        let form: Vec<OpCode> = obf.instructions[..guard].iter().map(|i| i.opcode).collect();
        forms.insert(format!("{form:?}"));

        let module = hao_deob::deobfuscate(module).unwrap();
        let deob = get_body(&module);
        let opcodes: Vec<OpCode> = deob.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(opcodes.last(), Some(&OpCode::Ret), "seed {seed}");
        assert!(holds_i4(&deob, VALUE), "seed {seed}: the value is gone");
        assert!(!has_guard_branch(&deob), "seed {seed}: {opcodes:?}");
        assert!(!calls_processor_count(&deob), "seed {seed}: {opcodes:?}");
    }
    assert_eq!(forms.len(), 3, "the seeds cover every form: {forms:?}");
}
