//! Stripping a protector's module-initializer checks must leave a module
//! initializer the program depends on alone.

mod support;

use hao::dotnet::il::Emitter;
use hao::prelude::*;
use support::program::{deobfuscate_and_compare, Program};

/// ```text
/// static class HaoIntegrity { public static void Verify() { print(7); } }
/// <Module>: static <Module>() { HaoIntegrity.Verify(); }
/// Main: print(1);                                         // 7, 1
/// ```
///
/// The module initializer's call does something the program shows, whatever
/// the type it calls is named.
fn module_initializer_with_an_effect() -> Module {
    let mut program = Program::new("NeededInit");
    let write_line = program.write_line.clone();
    let setup = program.module.add_static_class("", "HaoIntegrity").unwrap();
    let verify = setup.add_method(
        Method::public_static("Verify", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(7).call(&write_line).ret();
            }),
        ),
    );
    let global = program.module.global_type().unwrap();
    global.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.call(verify.clone()).ret();
    })));
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(1).call(&write_line).ret();
    }))
}

#[test]
fn a_module_initializer_with_an_effect_is_kept() {
    deobfuscate_and_compare("NeededInit", module_initializer_with_an_effect);
}
