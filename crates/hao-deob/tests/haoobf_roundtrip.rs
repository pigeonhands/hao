//! Round-trips hao-obf -> hao-deob: obfuscate a branchy method carrying a string
//! literal (control-flow flattening + string encryption), then deobfuscate and
//! confirm the flattening is gone and the literal is recovered.

use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::{
    constants::Constants,
    controlflow::{ControlFlow, Mode},
};
use hao_obf::Obfuscator;

const SECRET: &str = "hello secret world";

/// A module with `static string Pick(bool b) => b ? SECRET : "nope";` — branchy
/// enough for control-flow flattening, with a string literal for the constants pass.
fn module_with_branchy_secret() -> Module {
    let mut m = Module::new("Secret", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Pick",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::BOOL]),
        )
        .with_body(Emitter::build(|e| {
            let els = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brfalse, els);
            e.ldstr(SECRET);
            e.ret();
            e.mark(els);
            e.ldstr("nope");
            e.ret();
        })),
    );
    m
}

fn pick_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Pick")
        .expect("Pick exists")
        .get()
        .body
        .clone()
        .expect("Pick has a body")
}

fn has_switch(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Switch)
}

fn has_literal(body: &hao::dotnet::il::MethodBody, s: &str) -> bool {
    body.instructions
        .iter()
        .any(|i| matches!(&i.operand, Operand::String(lit) if lit == s))
}

#[test]
fn deobfuscates_hao_obf_control_flow_and_strings() {
    let mut module = module_with_branchy_secret();
    // Use the reversible `Switch` flattening here: hao-obf's default is now the
    // stronger keyed/chained transition (`Mode::KeyedSwitch`), whose unflattening is
    // a pending hao-deob feature (see the keyed-CF unflatten pass on the roadmap).
    // This test pins the round-trip for the mode the unflattener currently reverses.
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ControlFlow { mode: Mode::Switch })
        .add_protection(Constants::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: Pick is flattened (a switch dispatcher) and the plaintext is gone.
    let obf = pick_body(&module);
    assert!(has_switch(&obf), "hao-obf should have flattened Pick");
    assert!(
        !has_literal(&obf, SECRET),
        "hao-obf should have removed the plaintext"
    );

    // Deobfuscate: HaoObf auto-detects via the marker and reverses both passes.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = pick_body(&module);
    assert!(
        !has_switch(&deob),
        "control-flow flattening should be reversed"
    );
    assert!(
        has_literal(&deob, SECRET),
        "the string literal should be recovered"
    );
}
