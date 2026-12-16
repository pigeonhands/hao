//! A scoped protection (`add_protection_for` + `Scope`) applies only to the
//! methods that match.

use hao::dotnet::il::Const;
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

/// Whether `name`'s body still loads the literal `value` verbatim. Arithmetic
/// mutation replaces the literal with a computed chain, so a mutated method no
/// longer holds it — a shape-agnostic "was this method touched?" signal.
fn holds_literal(module: &Module, name: &str, value: i32) -> bool {
    module
        .all_methods()
        .iter()
        .find(|m| m.get().name == name)
        .and_then(|m| m.get().body.clone())
        .map(|b| {
            b.instructions
                .iter()
                .any(|i| i.const_value() == Some(Const::I4(value)))
        })
        .unwrap_or(false)
}

#[test]
fn scope_limits_protection_to_matching_methods() {
    let mut module = module_two_methods();
    // Arithmetic mutation scoped to `A` only.
    Obfuscator::new()
        .add_protection_for(Arithmetic::new(), Scope::named("A"))
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        !holds_literal(&module, "A", 1000),
        "A (in scope) should be mutated away from the literal"
    );
    assert!(
        holds_literal(&module, "B", 1000),
        "B (out of scope) should still hold the literal"
    );
}
