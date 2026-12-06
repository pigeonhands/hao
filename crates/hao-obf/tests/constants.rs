//! String encryption removes plaintext literals, injects a decoder, and the
//! decoded strings print correctly when run under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::constants::Constants;
use hao_obf::Obfuscator;

/// A console app printing two string literals.
fn greeting_module() -> Module {
    let mut module = Module::new("Greet", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            e.ldstr("hello secret world")
                .emit(Instruction::call(write_line.clone()));
            e.ldstr("ünïcödé ✓").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn any_ldstr_equals(module: &Module, text: &str) -> bool {
    module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(&i.operand, Operand::String(s) if s == text))
        })
    })
}

#[test]
fn removes_plaintext_and_injects_decoder() {
    let mut module = greeting_module();
    assert!(any_ldstr_equals(&module, "hello secret world"));

    Obfuscator::new()
        .without_rename()
        .without_control_flow()
        .constants(Constants::new())
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        !any_ldstr_equals(&module, "hello secret world"),
        "plaintext literal must be gone"
    );
    assert!(
        !any_ldstr_equals(&module, "ünïcödé ✓"),
        "unicode plaintext literal must be gone"
    );
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoStrings"),
        "decoder type injected"
    );
}

fn run(module: &Module, name: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Greet.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Greet.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join("Greet.dll"))
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "exe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn decoded_strings_print_correctly() {
    let mut module = greeting_module();
    Obfuscator::new()
        .without_rename()
        .without_control_flow()
        .obfuscate(&mut module)
        .unwrap();
    match run(&module, "constants_run") {
        Some(stdout) => assert_eq!(stdout, "hello secret world\nünïcödé ✓\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn full_pipeline_with_constants_runs() {
    let mut module = greeting_module();
    // All protections (constants + rename publics + control-flow) together.
    Obfuscator::new()
        .rename(hao_obf::protections::rename::Rename {
            mode: hao_obf::protections::rename::NameMode::Short,
            rename_public: true,
        })
        .obfuscate(&mut module)
        .unwrap();
    assert!(!any_ldstr_equals(&module, "hello secret world"));
    match run(&module, "constants_full") {
        Some(stdout) => assert_eq!(stdout, "hello secret world\nünïcödé ✓\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}
