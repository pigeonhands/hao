//! Reference proxy redirects static calls through generated forwarders, and the
//! program still runs correctly under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::reference_proxy::{ProxyMode, ReferenceProxy};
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
            mode: ProxyMode::Delegate,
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

#[test]
fn inaccessible_private_target_is_not_proxied() {
    // A private static method, called from its own type, must NOT be forwarded:
    // a forwarder in HaoProxies couldn't access it (MethodAccessException).
    let mut module = Module::new("Priv", ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let secret = program.add_method(
        Method::new(
            MethodFlags::Private | MethodFlags::Static | MethodFlags::HideBySig,
            "Secret",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.emit(Instruction::call(secret));
            e.op(OpCode::Pop).ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    // Main still calls `Secret` directly (not a generated forwarder).
    let main = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Main")
        .unwrap();
    let calls_secret = main
        .get()
        .body
        .clone()
        .unwrap()
        .instructions
        .iter()
        .any(|i| matches!(&i.operand, Operand::Token(t) if t.name() == "Secret"));
    assert!(calls_secret, "private target must be left un-proxied");
}

#[test]
fn newobj_is_routed_through_proxy() {
    let mut module = instance_module();
    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    // Main's `newobj Greeter` is rewritten to a `call` into a static forwarder.
    let main = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Main")
        .unwrap();
    let body = main.get().body.clone().unwrap();
    assert!(
        !body.instructions.iter().any(|i| i.opcode == OpCode::Newobj),
        "newobj should be forwarded away from the call site"
    );
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Call));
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

/// A call whose receiver/return is open generic (an in-module generic type's
/// instance method referenced by its method-def token) is not proxied: the
/// forwarder is non-generic and could not express `!0`.
#[test]
fn open_generic_target_is_not_proxied() {
    let mut module = Module::new("Gen", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    // sealed class Box`1<T> { T Get() => throw; }
    let boxed = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "",
        "Box`1",
        Some(object.clone()),
    ));
    boxed.get_mut().generic_params = vec![Entry::new(GenericParam {
        number: 0,
        flags: Default::default(),
        name: "T".to_string(),
        constraints: Vec::new(),
        custom_attributes: Vec::new(),
    })];
    let get = boxed.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::MVar(0), vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.op(OpCode::Ldnull).op(OpCode::Throw);
        })),
    );

    // static void Use(object b) { ((Box`1)b).Get(); }  (references Get by def token)
    let host = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Host",
        Some(object),
    ));
    host.add_method(
        Method::public_static(
            "Use",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::OBJECT]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).callvirt(get.clone()).op(OpCode::Pop).ret();
        })),
    );

    Obfuscator::new()
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    assert_eq!(
        proxy_method_count(&module),
        0,
        "an open-generic call is left unproxied"
    );
}
