//! End-to-end test of the ConfuserEx strategy over the full public pipeline,
//! using a hao-emitted fixture: a module whose `Main` is control-flow-flattened
//! into a switch dispatcher and stamped with ConfuserEx's marker attribute. Run
//! [`deobfuscate`], then check the dispatcher is gone and — when `dotnet` is
//! available — that the program still prints the same value.

use std::process::Command;

use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A console program printing `10 + 5`, but with `Main` flattened into a
/// ConfuserEx-style `switch (state)` dispatcher, and the assembly stamped with
/// `ConfusedByAttribute`.
fn flattened_confused_program() -> Module {
    let mut module = Module::new("Flat", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    let program = module.add_static_class("Flat", "Program").unwrap();

    let mut e = Emitter::new();
    let x = e.declare_local(TypeSig::INT32);
    let state = e.declare_local(TypeSig::INT32);
    let dispatch = e.label();
    let l0 = e.label();
    let l1 = e.label();
    let l2 = e.label();

    e.ldc_i4(0);
    e.stloc(state);
    e.branch(OpCode::Br, dispatch);

    e.mark(dispatch);
    e.ldloc(state);
    e.switch(vec![l0, l1, l2]);
    e.branch(OpCode::Br, dispatch);

    e.mark(l0); // x = 10; state = 1
    e.ldc_i4(10);
    e.stloc(x);
    e.ldc_i4(1);
    e.stloc(state);
    e.branch(OpCode::Br, dispatch);

    e.mark(l1); // x = x + 5; state = 2
    e.ldloc(x);
    e.ldc_i4(5);
    e.op(OpCode::Add);
    e.stloc(x);
    e.ldc_i4(2);
    e.stloc(state);
    e.branch(OpCode::Br, dispatch);

    e.mark(l2); // Console.WriteLine(x);
    e.ldloc(x);
    e.call(&write_line);
    e.ret();

    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(e.finish()),
    );
    module.entry_point = Some(main);

    // Stamp the ConfuserEx marker so detection fires.
    let object = module.corlib_type(SystemType::Object).unwrap();
    let attr_type = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "ConfusedByAttribute",
        Some(object),
    ));
    let ctor = attr_type.add_method(Method::new(
        MethodFlags::Public | MethodFlags::SpecialName | MethodFlags::RTSpecialName,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![]),
    ));
    module
        .assembly
        .as_ref()
        .unwrap()
        .get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(
            CustomAttributeCtor::Method(ctor),
        ));

    module
}

#[test]
fn unflattens_main() {
    let clean = hao_deob::deobfuscate(flattened_confused_program()).unwrap();
    let reloaded = Module::from_bytes(&clean.write().unwrap()).unwrap();
    let main = reloaded.find_method("Flat.Program", "Main").unwrap();
    let main = main.get();
    let body = main.body.as_ref().unwrap();
    assert!(
        !body.instructions.iter().any(|i| i.opcode == OpCode::Switch),
        "switch dispatcher should be gone"
    );
}

#[test]
fn preserves_behaviour_under_dotnet() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("flat");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Flat.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let run = |bytes: &[u8]| -> Option<String> {
        std::fs::write(dir.join("Flat.dll"), bytes).unwrap();
        match Command::new("dotnet").arg(dir.join("Flat.dll")).output() {
            Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => panic!("dotnet failed: {}", String::from_utf8_lossy(&o.stderr)),
            Err(_) => None,
        }
    };

    let before = flattened_confused_program().write().unwrap();
    let after = hao_deob::deobfuscate(flattened_confused_program())
        .unwrap()
        .write()
        .unwrap();

    let Some(before_out) = run(&before) else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    let after_out = run(&after).unwrap();
    assert_eq!(before_out.trim(), "15");
    assert_eq!(before_out, after_out, "unflattening changed behaviour");
}
