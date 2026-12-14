//! RSA-signed integrity: the written image carries an RSA signature trailer and
//! an injected check that verifies it with BCL crypto. Untampered runs; a
//! corrupted signature blocks execution. Cross-platform (validated on Linux).
#![cfg(feature = "integrity")]

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_tamper::AntiTamper;
use hao_obf::protections::integrity::Integrity;
use hao_obf::Obfuscator;

fn ok_module() -> Module {
    let mut module = Module::new("Integ", ModuleKind::Console, TargetRuntime::NetCore(9));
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

fn obfuscated() -> Vec<u8> {
    let mut module = ok_module();
    let obf = Obfuscator::new().add_protection(Integrity::new());
    obf.obfuscate(&mut module).unwrap();
    assert!(module
        .all_types()
        .iter()
        .any(|t| t.get().name == "HaoIntegrity"));
    obf.write(&module).expect("write with signature")
}

fn run(bytes: &[u8], name: &str) -> Option<(bool, String)> {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Integ.dll"), bytes).unwrap();
    std::fs::write(
        dir.join("Integ.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join("Integ.dll"))
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

#[test]
fn untampered_runs() {
    let data = obfuscated();
    match run(&data, "integ_ok") {
        Some((ok, stdout)) => {
            assert!(ok, "untampered signed exe should run");
            assert_eq!(stdout, "ok\n");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn tampering_is_detected() {
    let mut data = obfuscated();
    // Corrupt the signature trailer: re-hash of the body still matches, but the
    // signature no longer verifies against it.
    let n = data.len();
    data[n - 1] ^= 0xFF;
    match run(&data, "integ_bad") {
        Some((_, stdout)) => assert_ne!(stdout, "ok\n", "tampered signed exe must not run Main"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// Anti-tamper and integrity stack their (self-describing) trailers and inject
/// distinct types — enabling both must still produce a module that loads and
/// runs (neither verify breaks the other's frame).
fn both_obfuscated() -> Vec<u8> {
    let mut module = ok_module();
    // Anti-tamper first, then integrity: two frames, integrity's outermost.
    let obf = Obfuscator::new()
        .add_protection(AntiTamper::new())
        .add_protection(Integrity::new());
    obf.obfuscate(&mut module).unwrap();
    // Distinct injected types — no duplicate `HaoIntegrity`.
    let names: Vec<String> = module
        .all_types()
        .iter()
        .map(|t| t.get().name.to_string())
        .collect();
    assert_eq!(
        names.iter().filter(|n| *n == "HaoIntegrity").count(),
        1,
        "exactly one HaoIntegrity type"
    );
    assert_eq!(
        names.iter().filter(|n| *n == "HaoAntiTamper").count(),
        1,
        "exactly one HaoAntiTamper type"
    );
    obf.write(&module).expect("write with stacked trailers")
}

#[test]
fn both_protections_compose() {
    let data = both_obfuscated();
    match run(&data, "both_ok") {
        Some((ok, stdout)) => {
            assert!(
                ok,
                "exe with both tamper checks should run: both frames verify"
            );
            assert_eq!(stdout, "ok\n");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn both_protections_detect_tampering() {
    let mut data = both_obfuscated();
    // Corrupt a byte in the image body (before either trailer): both the FNV
    // body hash and the RSA signature are then over the wrong bytes, so neither
    // verify passes and Main never runs.
    data[512] ^= 0xFF;
    match run(&data, "both_bad") {
        Some((_, stdout)) => assert_ne!(stdout, "ok\n", "tampered exe must not run Main"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}
