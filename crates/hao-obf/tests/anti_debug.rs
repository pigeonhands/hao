//! Anti-debug injects a module cctor with a debugger check; with no debugger
//! attached the program runs normally.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_debug::AntiDebug;
use hao_obf::Obfuscator;

fn ok_module() -> Module {
    let mut module = Module::new("Ok", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("ok").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn has_module_cctor(module: &Module) -> bool {
    module
        .global_type()
        .map(|g| g.get().methods.iter().any(|m| m.get().is_cctor()))
        .unwrap_or(false)
}

#[test]
fn injects_module_cctor() {
    let mut module = ok_module();
    assert!(!has_module_cctor(&module));
    Obfuscator::new()
        .add_protection(AntiDebug::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(has_module_cctor(&module), "module cctor injected");
}

#[test]
fn runs_normally_without_debugger() {
    let mut module = ok_module();
    Obfuscator::new()
        .add_protection(AntiDebug::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("antidebug_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Ok.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Ok.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Ok.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ok\n");
}
