//! What one deobfuscator exposes, the others get to work on: the pipeline
//! keeps going round while the module changes.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use hao_deob::deobfuscators::generic::{ProxyInline, VmDevirt};
use hao_deob::{Pipeline, ProgressEvent};
use hao_obf::protections::reference_proxy::ReferenceProxy;
use hao_obf::protections::vm::Vm;
use hao_obf::Obfuscator;
use support::program::{callees, print_each, transform_and_compare, Program};

/// ```text
/// static int Secret(int x) { print(x); return x + 1; }
/// static int Check() => Secret(1);
/// Main: print(Check());                    // 1, 2
/// ```
fn program_with_a_call() -> Module {
    let program = Program::new("Rounds");
    let write_line = program.write_line.clone();
    let secret = program.add_static(
        "Secret",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        Emitter::build(|e| {
            e.ldarg(0).call(&write_line);
            e.ldarg(0).ldc_i4(1).op(OpCode::Add).ret();
        }),
    );
    let check = program.add_static(
        "Check",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldc_i4(1).call(secret.clone()).ret();
        }),
    );
    print_each(program, &[check])
}

/// Routes the calls through proxies, then virtualizes the methods that call
/// them.
fn protect(module: &mut Module) {
    Obfuscator::new()
        .with_seed(11)
        .add_protection(ReferenceProxy::new())
        .add_protection(Vm::new())
        .obfuscate(module)
        .unwrap();
}

#[test]
fn a_devirtualized_body_gets_its_proxies_inlined() {
    let clean = transform_and_compare("Rounds", program_with_a_call, |module| {
        protect(module);
        let taken = std::mem::replace(
            module,
            Module::new("Empty", ModuleKind::Dll, TargetRuntime::NetCore(9)),
        );
        // The proxy calls only appear once the second deobfuscator has lifted
        // the bodies out of the interpreter.
        *module = Pipeline::new()
            .with(ProxyInline)
            .with(VmDevirt)
            .run(taken)
            .unwrap();
    });
    assert_eq!(
        callees(&clean, "Rounds.Program", "Check"),
        ["Secret"],
        "the proxy the lifted body calls through is inlined"
    );
}

#[test]
fn a_detection_is_reported_once() {
    let mut module = program_with_a_call();
    protect(&mut module);
    assert!(
        hao_deob::engine::vm::present(&module),
        "the program is virtualized"
    );
    let mut detected = Vec::new();
    Pipeline::with_builtins()
        .run_with(module, &mut |event: &ProgressEvent| {
            if let ProgressEvent::Detected { name, .. } = event {
                detected.push(name.clone());
            }
        })
        .unwrap();
    let mut unique = detected.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(detected.len(), unique.len(), "{detected:?}");
}
