//! Anti-tamper: the written image carries a hash trailer, and an injected
//! module-cctor check (read own file, FNV-1a-64, compare) exits if it mismatches.
//! Cross-platform (managed File/BitConverter) — validated here on Linux.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_tamper::AntiTamper;
use hao_obf::protections::tamper::TamperAction;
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

/// Writes `bytes` as Tamper.dll and runs it, returning (success, stdout) — or
/// `None` when the `dotnet` host isn't installed.
fn run(bytes: &[u8]) -> Option<(bool, String)> {
    let out = hao::testing::run_under_dotnet(bytes, "Tamper").ok()?;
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
    match run(&data) {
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
    match run(&data) {
        Some((_, stdout)) => assert_ne!(stdout, "ok\n", "tampered exe must not run Main"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// Obfuscate with a chosen tamper response.
fn obfuscated_with(action: TamperAction) -> Vec<u8> {
    let mut module = ok_module();
    let obf = Obfuscator::new().add_protection(AntiTamper::new().on_tamper(action));
    obf.obfuscate(&mut module).unwrap();
    obf.write(&module).expect("write with trailer")
}

#[test]
fn tamper_exit_code_is_configurable() {
    let mut data = obfuscated_with(TamperAction::Exit(42));
    let n = data.len();
    data[n - 1] ^= 0xFF;
    let Ok(out) = hao::testing::run_under_dotnet(&data, "Tamper") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(
        out.status.code(),
        Some(42),
        "the configured exit code fires on tamper"
    );
    assert_ne!(String::from_utf8_lossy(&out.stdout), "ok\n");
}

#[test]
fn fail_fast_on_tamper() {
    let mut data = obfuscated_with(TamperAction::FailFast(Some("hao integrity".into())));
    let n = data.len();
    data[n - 1] ^= 0xFF;
    let Ok(out) = hao::testing::run_under_dotnet(&data, "Tamper") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    // FailFast aborts the process (non-zero / killed), never a clean exit 0,
    // and writes its message to stderr.
    assert!(!out.status.success(), "FailFast must crash the process");
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("hao integrity"),
        "FailFast message should reach stderr, got: {stderr}"
    );
}
