//! Reference proxy redirects static calls through generated forwarders, and the
//! program still runs correctly under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::reference_proxy::{Mode, ReferenceProxy};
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

#[test]
fn delegate_mode_hides_static_calls_and_runs() {
    let mut module = hello_module();
    Obfuscator::new()
        .add_protection(ReferenceProxy {
            mode: Mode::Delegate,
        })
        .obfuscate(&mut module)
        .unwrap();

    // A delegate type was generated, and some forwarder invokes through it
    // (callvirt) rather than directly calling the target.
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name.starts_with("HaoDelegate_")),
        "a delegate type is generated for the static call"
    );
    let has_callvirt_forwarder = module.all_types().iter().any(|t| {
        t.get().name == "HaoProxies"
            && t.get().methods.iter().any(|m| {
                m.get()
                    .body
                    .as_ref()
                    .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Callvirt))
            })
    });
    assert!(has_callvirt_forwarder, "forwarder invokes via the delegate");

    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("proxy_delegate");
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
        "delegate-proxied exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "via proxy\n");
}

/// A module with an intra-module instance/virtual call, to exercise instance
/// proxying.
fn instance_module() -> Module {
    let mut module = Module::new("Inst", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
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

    // class Greeter { public Greeter() {} public string Hi() => "hi"; }
    let greeter = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Greeter",
        Some(object.clone()),
    ));
    greeter.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    let hi = greeter.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Hi",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("hi").ret();
        })),
    );
    let ctor = greeter.get().methods[0].clone();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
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
            e.emit(Instruction::newobj(ctor));
            e.emit(Instruction::callvirt(hi));
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn instance_calls_run_through_proxy() {
    let mut module = instance_module();
    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(proxy_method_count(&module) >= 1);

    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("proxy_instance");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Inst.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Inst.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Inst.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "instance-proxied exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hi\n");
}
