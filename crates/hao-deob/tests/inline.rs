//! End-to-end test for pure-call inlining: a program whose `Main` prints the
//! result of a side-effect-free static method that computes a constant via
//! obfuscated arithmetic. After `deobfuscate` the call is gone, replaced by the
//! literal — and `dotnet` confirms the output is unchanged.

use std::process::Command;

use hao::dotnet::il::{Emitter, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

fn program_with_pure_call() -> Module {
    let mut module = Module::new("Inl", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    let program = module.add_static_class("Inl", "Program").unwrap();

    // static int Secret() { int s=0; for (int i=0;i<7;i++) s+=6; return s; } == 42.
    // A loop, so only the bounded interpreter (not straight-line emulation) can
    // fold it — proving branch/loop inlining end to end.
    let secret = program.add_method(
        Method::public_static("Secret", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                let s = e.declare_local(TypeSig::INT32);
                let i = e.declare_local(TypeSig::INT32);
                let head = e.label();
                let body = e.label();
                e.ldc_i4(0);
                e.stloc(s);
                e.ldc_i4(0);
                e.stloc(i);
                e.branch(OpCode::Br, head);
                e.mark(body);
                e.ldloc(s);
                e.ldc_i4(6);
                e.op(OpCode::Add);
                e.stloc(s);
                e.ldloc(i);
                e.ldc_i4(1);
                e.op(OpCode::Add);
                e.stloc(i);
                e.mark(head);
                e.ldloc(i);
                e.ldc_i4(7);
                e.branch(OpCode::Blt, body);
                e.ldloc(s);
                e.ret();
            }),
        ),
    );

    // static void Main() { Console.WriteLine(Secret()); }
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.call(secret.clone());
                e.call(&write_line);
                e.ret();
            }),
        ),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn inlines_pure_call_to_literal() {
    let clean = hao_deob::deobfuscate(program_with_pure_call()).unwrap();
    let reloaded = Module::from_bytes(&clean.write().unwrap()).unwrap();
    let main = reloaded.find_method("Inl.Program", "Main").unwrap();
    let main = main.get();
    let body = main.body.as_ref().unwrap();

    // Main now loads the literal 42 and calls only WriteLine (one call, not two).
    let loads_42 = body
        .instructions
        .iter()
        .any(|i| matches!(i.operand, Operand::Int32(42)));
    let calls = body
        .instructions
        .iter()
        .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt))
        .count();
    assert!(loads_42, "Secret() should be inlined to the literal 42");
    assert_eq!(calls, 1, "only the WriteLine call should remain");
}

#[test]
fn preserves_behaviour_under_dotnet() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("inl");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Inl.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let run = |bytes: &[u8]| -> Option<String> {
        std::fs::write(dir.join("Inl.dll"), bytes).unwrap();
        match Command::new("dotnet").arg(dir.join("Inl.dll")).output() {
            Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => panic!("dotnet failed: {}", String::from_utf8_lossy(&o.stderr)),
            Err(_) => None,
        }
    };

    let before = program_with_pure_call().write().unwrap();
    let after = hao_deob::deobfuscate(program_with_pure_call())
        .unwrap()
        .write()
        .unwrap();

    let Some(before_out) = run(&before) else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    let after_out = run(&after).unwrap();
    assert_eq!(before_out.trim(), "42");
    assert_eq!(before_out, after_out, "inlining changed behaviour");
}
