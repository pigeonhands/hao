//! End-to-end tests for the protector-agnostic engine, using assemblies emitted
//! by `hao` itself as fixtures: build a module with an obfuscation pattern, run
//! [`deobfuscate`], reload the result, and check the pattern is gone — and, when
//! `dotnet` is available, that the program still prints the same thing.

use std::process::Command;

use hao::dotnet::il::{Emitter, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A console program whose `Main` prints `live`, but reaches the print through
/// an opaque predicate (`if (1 == 0) print(dead);`) guarding dead code that
/// prints `dead`. A correct deobfuscator removes the dead arm entirely.
fn opaque_predicate_program(live: i32, dead: i32) -> Module {
    let mut module = Module::new("Opaque", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    let program = module.add_static_class("Opaque", "Program").unwrap();

    let mut e = Emitter::new();
    let dead_arm = e.label();
    // ldc.i4.1; brfalse dead_arm   -> always false, never taken
    e.ldc_i4(1);
    e.branch(OpCode::Brfalse, dead_arm);
    e.ldc_i4(live);
    e.call(&write_line);
    e.ret();
    e.mark(dead_arm);
    e.ldc_i4(dead);
    e.call(&write_line);
    e.ret();

    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(e.finish()),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn removes_opaque_dead_code() {
    let module = opaque_predicate_program(100, 999);
    let clean = hao_deob::deobfuscate(module).unwrap();

    // Round-trips through a real write + reload.
    let reloaded = Module::from_bytes(&clean.write().unwrap()).unwrap();
    let main = reloaded.find_method("Opaque.Program", "Main").unwrap();
    let main = main.get();
    let body = main.body.as_ref().unwrap();

    let loads_dead = body
        .instructions
        .iter()
        .any(|i| matches!(i.operand, Operand::Int32(999)));
    let loads_live = body
        .instructions
        .iter()
        .any(|i| matches!(i.operand, Operand::Int32(100)));
    assert!(!loads_dead, "dead arm (prints 999) should be removed");
    assert!(loads_live, "live path (prints 100) must remain");
}

#[test]
fn preserves_behaviour_under_dotnet() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("opaque");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Opaque.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let run = |bytes: &[u8]| -> Option<String> {
        std::fs::write(dir.join("Opaque.dll"), bytes).unwrap();
        let output = Command::new("dotnet").arg(dir.join("Opaque.dll")).output();
        match output {
            Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => panic!("dotnet failed: {}", String::from_utf8_lossy(&o.stderr)),
            Err(_) => None, // dotnet not installed
        }
    };

    let before = opaque_predicate_program(100, 999).write().unwrap();
    let after = hao_deob::deobfuscate(opaque_predicate_program(100, 999))
        .unwrap()
        .write()
        .unwrap();

    let Some(before_out) = run(&before) else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    let after_out = run(&after).unwrap();
    assert_eq!(before_out.trim(), "100");
    assert_eq!(before_out, after_out, "deobfuscation changed behaviour");
}
