//! Resource encryption: an embedded resource's bytes are encrypted in the
//! manifest and decrypted when read through GetManifestResourceStream, so the
//! program still sees the plaintext. Cross-platform (managed Stream APIs).

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::resources::Resources;
use hao_obf::Obfuscator;

const SECRET: &str = "hello world";

fn resource_module() -> Module {
    let mut module = Module::new("Res", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let assembly = module
        .corlib_type(("System.Reflection", "Assembly"))
        .unwrap();
    let get_exec = module
        .import_method_on(
            &assembly,
            "GetExecutingAssembly",
            MethodSig::new_static(TypeSig::class(assembly.clone()), vec![]),
        )
        .unwrap();
    let stream = module.corlib_type(("System.IO", "Stream")).unwrap();
    let get_mrs = module
        .import_method_on(
            &assembly,
            "GetManifestResourceStream",
            MethodSig::new_instance(TypeSig::class(stream.clone()), vec![TypeSig::STRING]),
        )
        .unwrap();
    let reader = module.corlib_type(("System.IO", "StreamReader")).unwrap();
    let reader_ctor = module
        .import_method_on(
            &reader,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::class(stream.clone())]),
        )
        .unwrap();
    let read_to_end = module
        .import_method_on(
            &reader,
            "ReadToEnd",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();

    // Embed the resource.
    module.resources.push(Entry::new(ManifestResource {
        flags: ManifestResourceFlags::Public,
        name: "greeting".into(),
        data: ResourceData::Embedded(SECRET.as_bytes().to_vec()),
        custom_attributes: vec![],
    }));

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
            // Console.WriteLine(new StreamReader(Assembly.GetExecutingAssembly()
            //     .GetManifestResourceStream("greeting")).ReadToEnd());
            e.emit(Instruction::call(get_exec));
            e.ldstr("greeting").emit(Instruction::callvirt(get_mrs));
            e.emit(Instruction::newobj(reader_ctor));
            e.emit(Instruction::callvirt(read_to_end));
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn resource_bytes(module: &Module) -> Vec<u8> {
    let r = module.resources[0].get();
    match &r.data {
        ResourceData::Embedded(b) => b.clone(),
        _ => Vec::new(),
    }
}

#[test]
fn encrypts_and_injects_decrypter() {
    let mut module = resource_module();
    assert_eq!(resource_bytes(&module), SECRET.as_bytes());

    Obfuscator::new()
        .add_protection(Resources::new())
        .obfuscate(&mut module)
        .unwrap();

    assert_ne!(
        resource_bytes(&module),
        SECRET.as_bytes(),
        "resource bytes must be encrypted"
    );
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoResources"),
        "decrypter injected"
    );
}

#[test]
fn encrypted_resource_reads_back_at_runtime() {
    let mut module = resource_module();
    Obfuscator::new()
        .add_protection(Resources::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("resources_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Res.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Res.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Res.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "resource exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello world\n");
}

/// A module with an embedded resource but no `GetManifestResourceStream` call
/// must be left completely untouched: encrypting the resource without injecting
/// (and reaching) a decryptor would corrupt it.
#[test]
fn no_read_site_leaves_resources_untouched() {
    let mut module = Module::new("NoRead", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    module.resources.push(Entry::new(ManifestResource {
        flags: ManifestResourceFlags::Public,
        name: "greeting".into(),
        data: ResourceData::Embedded(SECRET.as_bytes().to_vec()),
        custom_attributes: vec![],
    }));
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "C",
        Some(object),
    ));
    program.add_method(
        Method::public_static("Nop", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );

    Obfuscator::new()
        .add_protection(Resources::new())
        .obfuscate(&mut module)
        .unwrap();

    assert_eq!(
        resource_bytes(&module),
        SECRET.as_bytes(),
        "resource bytes must be left in plaintext when no read site exists"
    );
    assert!(
        !module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoResources"),
        "no decrypter injected without a read site"
    );
}
