//! A scoped protection (`add_protection_for` + `Scope`) applies only to the
//! methods that match.

use hao::dotnet::il::OpCode;
use hao::prelude::*;
use hao_obf::protections::arithmetic::Arithmetic;
use hao_obf::{Obfuscator, Scope};

/// Two static methods `A`/`B`, each returning the literal 1000.
fn module_two_methods() -> Module {
    let mut module = Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("S", "H").unwrap();
    for name in ["A", "B"] {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(1000);
                    e.ret();
                }),
            ),
        );
    }
    module
}

fn has_xor(module: &Module, name: &str) -> bool {
    module
        .all_methods()
        .iter()
        .find(|m| m.get().name == name)
        .and_then(|m| m.get().body.clone())
        .map(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Xor))
        .unwrap_or(false)
}

#[test]
fn scope_limits_protection_to_matching_methods() {
    let mut module = module_two_methods();
    // Arithmetic mutation (emits an xor) scoped to `A` only.
    Obfuscator::new()
        .add_protection_for(Arithmetic::new(), Scope::named("A"))
        .obfuscate(&mut module)
        .unwrap();

    assert!(has_xor(&module, "A"), "A (in scope) should be mutated");
    assert!(
        !has_xor(&module, "B"),
        "B (out of scope) should be untouched"
    );
}
