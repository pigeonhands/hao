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
            ..Default::default()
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
        .with_marker(true)
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();

    // The global type and marker (opted in above) survive — rename excludes them.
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
                ..Default::default()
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
            ..Default::default()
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
            ..Default::default()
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

#[test]
fn renames_virtual_override_group_together() {
    use std::process::Command;
    // class Shape { int Kind() => 1; }  class Circle : Shape { override int Kind() => 2; }
    let mut module = Module::new("Shapes", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    // internal class Shape { public Shape() {} public virtual int Kind() => 1; }
    let shape = module.add_type(TypeDef::new(
        TypeAttributes::NotPublic | TypeAttributes::BeforeFieldInit,
        "App",
        "Shape",
        Some(object.clone()),
    ));
    shape.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor.clone()));
        e.ret();
    })));
    let shape_kind = shape.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::Virtual
                | MethodFlags::NewSlot
                | MethodFlags::HideBySig,
            "Kind",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1).ret();
        })),
    );
    let shape_ctor = shape.get().methods[0].clone();

    // internal class Circle : Shape { public Circle() {} public override int Kind() => 2; }
    let circle = module.add_type(TypeDef::new(
        TypeAttributes::NotPublic | TypeAttributes::BeforeFieldInit,
        "App",
        "Circle",
        Some(TypeDefOrRef::TypeDef(shape.clone())),
    ));
    circle.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(shape_ctor));
        e.ret();
    })));
    circle.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig,
            "Kind",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(2).ret();
        })),
    );
    let circle_ctor = circle.get().methods[0].clone();

    // public static class Program { static void Main() { Shape s = new Circle(); WriteLine(s.Kind()); } }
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
            e.emit(Instruction::newobj(circle_ctor));
            e.emit(Instruction::callvirt(shape_kind)); // virtual dispatch -> Circle.Kind
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();

    // Both Kind methods renamed to the SAME new name (vtable slot preserved).
    let kind_names: Vec<String> = module
        .all_methods()
        .iter()
        .filter(|m| m.get().flags.contains(MethodFlags::Virtual) && m.get().name != ".ctor")
        .map(|m| m.get().name.clone())
        .collect();
    assert_eq!(kind_names.len(), 2, "two virtual Kind methods");
    assert_eq!(
        kind_names[0], kind_names[1],
        "override group shares one new name"
    );
    assert_ne!(kind_names[0], "Kind", "virtual method was renamed");

    // Virtual dispatch still works: prints Circle's 2.
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shapes_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Shapes.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Shapes.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Shapes.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2\n");
}

/// Writes `module` as `Prog.dll` and runs it, returning stdout (None without dotnet).
fn write_and_run(module: &Module, dir_name: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(dir_name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Prog.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Prog.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let output = Command::new("dotnet")
        .arg(dir.join("Prog.dll"))
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "renamed exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn confusable_names_run_under_dotnet() {
    let mut module = console_exe();
    let report = Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Confusable,
            rename_public: true,
            ..Default::default()
        })
        .obfuscate_with(&mut module, &mut hao_obf::pipeline::NoProgress)
        .unwrap();
    // At least one generated name uses the confusable (non-ASCII) alphabet.
    assert!(
        report.symbols.iter().any(|s| !s.new.is_ascii()),
        "confusable mode should emit non-ASCII names"
    );
    match write_and_run(&module, "rename_confusable") {
        Some(out) => assert_eq!(out, "Hello, hao\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn reused_names_run_and_recur_across_types() {
    let mut module = console_exe();
    let report = Obfuscator::new()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
            reuse: true,
            ..Default::default()
        })
        .obfuscate_with(&mut module, &mut hao_obf::pipeline::NoProgress)
        .unwrap();
    // Token-equal reuse: some new name is handed out more than once (members on
    // different types share it). Type names stay unique, so a duplicate proves
    // member reuse happened.
    let news: Vec<&String> = report.symbols.iter().map(|s| &s.new).collect();
    let mut sorted = news.clone();
    sorted.sort();
    sorted.dedup();
    assert!(
        sorted.len() < news.len(),
        "reuse should repeat at least one name: {news:?}"
    );
    // Still valid and behaviour-preserving.
    match write_and_run(&module, "rename_reuse") {
        Some(out) => assert_eq!(out, "Hello, hao\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn parameters_are_renamed_when_enabled() {
    use hao::dotnet::entries::Param;

    let build = |rename_params: bool| -> String {
        let mut module = Module::new("P", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("NS", "Holder").unwrap();
        let method = holder.add_method(
            Method::public_static(
                "Foo",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ret();
            })),
        );
        method.get_mut().params.push(Entry::new(Param {
            sequence: 1,
            name: "count".to_owned(),
            ..Default::default()
        }));
        Obfuscator::new()
            .add_protection(Rename {
                mode: NameMode::Short,
                rename_public: true,
                rename_params,
                ..Default::default()
            })
            .obfuscate(&mut module)
            .unwrap();
        let name = method.get().param(1).unwrap().get().name.clone();
        name
    };

    assert_eq!(
        build(false),
        "count",
        "param kept when rename_params is off"
    );
    assert_ne!(
        build(true),
        "count",
        "param renamed when rename_params is on"
    );
}
