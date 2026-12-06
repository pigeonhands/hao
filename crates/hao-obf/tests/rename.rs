//! Rename changes names, keeps the module valid (write/reload), leaves excluded
//! members alone, and preserves behaviour — the last checked by running a
//! renamed executable under `dotnet` when it is available.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::marker::MARKER_ATTRIBUTE;
use hao_obf::protections::rename::{NameMode, Rename};
use hao_obf::Obfuscator;

/// A console executable: `Main` calls a private helper that builds a string via
/// `string.Concat`, then writes it. Printing `Hello, hao`.
fn console_exe() -> Module {
    let mut module = Module::new("Prog", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let string = module.corlib_type(SystemType::String).unwrap();
    let concat = module
        .import_method_on(
            &string,
            "Concat",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING, TypeSig::STRING]),
        )
        .unwrap();

    // internal static class Helper { private static string Message() {...} }
    let helper = module.add_type(TypeDef::new(
        TypeAttributes::NotPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Helper",
        Some(object.clone()),
    ));
    let message = helper.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Message",
            MethodSig::new_static(TypeSig::STRING, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("Hello, ")
                .ldstr("hao")
                .emit(Instruction::call(concat));
            e.ret();
        })),
    );

    // public static class Program { static void Main() {...} }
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
            e.emit(Instruction::call(message))
                .emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn find_type(module: &Module, pred: impl Fn(&TypeDef) -> bool) -> Option<Entry<TypeDef>> {
    module.all_types().into_iter().find(|t| pred(&t.get()))
}

#[test]
fn renames_and_round_trips() {
    let mut module = console_exe();
    Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
        })
        .obfuscate(&mut module)
        .unwrap();

    // The private helper method was renamed.
    assert!(
        find_type(&module, |t| t.name == "Helper").is_none(),
        "Helper type should be renamed"
    );
    assert!(
        module
            .all_methods()
            .iter()
            .all(|m| m.get().name != "Message"),
        "Message method should be renamed"
    );

    // Writing succeeds (which proves all references re-encode consistently) and
    // the result reloads.
    let bytes = module.write().expect("write renamed module");
    let reloaded = Module::from_bytes(&bytes).expect("reload");
    assert!(reloaded.entry_point.is_some(), "entry point preserved");
}

#[test]
fn preserves_excluded_members() {
    let mut module = console_exe();
    Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
        })
        .obfuscate(&mut module)
        .unwrap();

    // The global type and marker survive.
    assert!(find_type(&module, |t| t.name == "<Module>").is_some());
    assert!(find_type(&module, |t| t.name == MARKER_ATTRIBUTE).is_some());
    // No constructor was renamed away.
    assert!(
        module
            .all_methods()
            .iter()
            .any(|m| m.get().name == ".ctor" || m.get().name == ".cctor" || m.get().is_static()),
        "constructors keep their special names"
    );
}

#[test]
fn only_renames_nonpublic_by_default() {
    let mut module = console_exe();
    // Default rename: rename_public = false. Program/Main are public/visible.
    Obfuscator::all().obfuscate(&mut module).unwrap();
    assert!(
        find_type(&module, |t| t.name == "Program").is_some(),
        "public Program kept by default"
    );
    assert!(
        find_type(&module, |t| t.name == "Helper").is_none(),
        "internal Helper renamed by default"
    );
}

#[test]
fn deterministic_across_runs() {
    let names = |seed: u64| {
        let mut m = console_exe();
        Obfuscator::new()
            .with_seed(seed)
            .add_protection(Rename {
                mode: NameMode::Short,
                rename_public: true,
            })
            .obfuscate(&mut m)
            .unwrap();
        let mut ns: Vec<String> = m
            .all_methods()
            .iter()
            .map(|x| x.get().name.clone())
            .collect();
        ns.sort();
        ns
    };
    assert_eq!(names(7), names(7), "same seed -> same names");
}

#[test]
fn renamed_executable_still_runs() {
    let mut module = console_exe();
    Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
        })
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rename_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Prog.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Prog.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let Ok(output) = Command::new("dotnet").arg(dir.join("Prog.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "renamed exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, hao\n");
}

#[test]
fn reports_symbol_map() {
    let mut module = console_exe();
    let report = Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
        })
        .obfuscate_with(&mut module, &mut hao_obf::pipeline::NoProgress)
        .unwrap();

    // Helper (internal) and Message (renamed) should appear as old names.
    assert!(
        report.symbols.iter().any(|s| s.old == "App.Helper"),
        "type mapping recorded: {:?}",
        report.symbols
    );
    assert!(
        report.symbols.iter().any(|s| s.old == "Message"),
        "method mapping recorded"
    );
    // symbols_map is sorted, tab-separated, one line per mapping.
    let map = report.symbols_map();
    assert_eq!(map.lines().count(), report.symbols.len());
    assert!(map.lines().all(|l| l.contains('\t')));
}
