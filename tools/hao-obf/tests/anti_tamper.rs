//! Anti-tamper: the written image carries a hash trailer, and an injected
//! module-cctor check (read own file, FNV-1a-64, compare) exits if it mismatches.
//! Cross-platform (managed File/BitConverter) — validated here on Linux.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_tamper::AntiTamper;
use hao_obf::Obfuscator;

fn ok_module() -> Module {
    let mut module = Module::new("Tamper", ModuleKind::Console, TargetRuntime::NetCore(9));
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

/// Writes `bytes` as Tamper.dll and runs it, returning stdout (None if no dotnet).
fn run(bytes: &[u8], name: &str) -> Option<(bool, String)> {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Tamper.dll"), bytes).unwrap();
    std::fs::write(
        dir.join("Tamper.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join("Tamper.dll"))
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

fn obfuscated() -> Vec<u8> {
    let mut module = ok_module();
    let obf = Obfuscator::new().add_protection(AntiTamper::new());
    obf.obfuscate(&mut module).unwrap();
    // HaoAntiTamper + a module cctor were injected.
    assert!(module
        .all_types()
        .iter()
        .any(|t| t.get().name == "HaoAntiTamper"));
    assert!(module
        .global_type()
        .unwrap()
        .get()
        .methods
        .iter()
        .any(|m| m.get().is_cctor()));
    obf.write(&module).expect("write with trailer")
}

#[test]
fn untampered_runs() {
    let data = obfuscated();
    match run(&data, "tamper_ok") {
        Some((ok, stdout)) => {
            assert!(ok, "untampered exe should run");
            assert_eq!(stdout, "ok\n");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn tampering_is_detected() {
    let mut data = obfuscated();
    // Corrupt the stored-hash trailer (last byte): the body hash still matches
    // itself, but no longer equals the (now-wrong) stored value.
    let n = data.len();
    data[n - 1] ^= 0xFF;
    match run(&data, "tamper_bad") {
        Some((_, stdout)) => assert_ne!(stdout, "ok\n", "tampered exe must not run Main"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}
