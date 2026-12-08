//! Round-trips a COMPOSED obfuscation through hao-deob. The failure this guards
//! against: opaque-field-predicates sets its guard constant `HaoGuard::K`, and a
//! later constant-pool run *pools that very value* — so `HaoGuard::.cctor` reads
//! `HaoPool.Values[..]`. Recovering `K` therefore needs the pool's `.cctor` to
//! run before the guard's, a cross-`.cctor` dependency the deobfuscator missed
//! until `run_initializers` iterated to a fixpoint. Per-protection tests pass in
//! isolation; only the composition exercises this.

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::constant_pool::ConstantPool;
use hao_obf::protections::opaque_field::OpaqueFieldPredicates;
use hao_obf::Obfuscator;

const VALUE: i32 = 9999;

/// `static int Get() => 9999;`
fn module_with_constant() -> Module {
    let mut module = Module::new("Pool", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Pool", "Holder").unwrap();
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

#[test]
fn deobfuscates_opaque_field_plus_constant_pool() {
    let mut module = module_with_constant();
    // Pipeline order runs opaque-field before constant-pool, so the guard's
    // value is pooled — reproducing the cross-`.cctor` dependency.
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaqueFieldPredicates::new())
        .add_protection(ConstantPool::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: `Get` now reads a static (the opaque-field guard and/or the
    // pooled literal) — it was a plain `ldc; ret` before.
    let obf = get_body(&module);
    assert!(
        obf.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld),
        "obfuscated Get should load a static (guard/pool)"
    );

    // Deobfuscated: the guard folds (its pooled value recovered) and the pool
    // read folds — `Get` loads no static, and the literal is back.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        !deob.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld),
        "the opaque-field guard + pool read should be folded away: {:?}",
        deob.instructions
            .iter()
            .map(|i| i.opcode)
            .collect::<Vec<_>>(),
    );
    assert!(
        deob.instructions
            .iter()
            .any(|i| i.const_value() == Some(Const::I4(VALUE))),
        "the original constant should be recovered"
    );
}
