//! Reference proxy redirects static calls through generated forwarders, and the
//! program still runs correctly under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::reference_proxy::ReferenceProxy;
use hao_obf::Obfuscator;

fn hello_module() -> Module {
    let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            e.ldstr("via proxy").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn proxy_method_count(module: &Module) -> usize {
    module
        .all_types()
        .iter()
        .filter(|t| t.get().name == "HaoProxies")
        .map(|t| t.get().methods.len())
        .sum()
}

#[test]
fn generates_forwarders() {
    let mut module = hello_module();
    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(proxy_method_count(&module) >= 1, "a forwarder is generated");
}

#[test]
fn proxied_executable_still_runs() {
    let mut module = hello_module();
    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("proxy_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Hello.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Hello.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Hello.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "proxied exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "via proxy\n");
}
