//! TypeScramble turns a static method's class-typed signature into method
//! generic parameters and rewrites call sites to a method-spec; the program
//! still runs under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::typescramble::TypeScramble;
use hao_obf::Obfuscator;

/// A module with `class Box {}`, `static Box Pick(Box a, Box b) => a;` and a
/// `Main` that calls `Pick(new Box(), new Box())` then prints "ok".
fn box_module() -> Module {
    let mut module = Module::new("Scramble", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    // public class Box { public Box() {} }
    let box_ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Box",
        Some(object.clone()),
    ));
    let box_ctor = box_ty.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor));
            e.ret();
        })),
    );
    let box_sig = TypeSig::class(TypeDefOrRef::TypeDef(box_ty.clone()));

    // static class Program
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    // static Box Pick(Box a, Box b) => a;
    let pick = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Pick",
            MethodSig::new_static(box_sig.clone(), vec![box_sig.clone(), box_sig.clone()]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ret();
        })),
    );
    // static void Main() { Pick(new Box(), new Box()); Console.WriteLine("ok"); }
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.emit(Instruction::newobj(box_ctor.clone()));
            e.emit(Instruction::newobj(box_ctor));
            e.emit(Instruction::call(pick));
            e.pop();
            e.ldstr("ok").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn find_method(module: &Module, name: &str) -> Entry<Method> {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == name)
        .expect("method")
}

#[test]
fn scrambles_signature_to_generics() {
    let mut module = box_module();
    Obfuscator::new()
        .add_protection(TypeScramble::new())
        .obfuscate(&mut module)
        .unwrap();

    let pick = find_method(&module, "Pick");
    let pick = pick.get();
    assert_eq!(pick.signature.generic_param_count, 1, "one generic param");
    assert!(
        pick.signature.flags.contains(SignatureFlags::GENERIC),
        "sig marked generic"
    );
    assert!(
        matches!(pick.signature.ret, TypeSig::MVar(0)),
        "return type scrambled to !!0, got {:?}",
        pick.signature.ret
    );
    assert!(
        pick.signature
            .params
            .iter()
            .all(|p| matches!(p, TypeSig::MVar(0))),
        "params scrambled to !!0"
    );
}

#[test]
fn scrambled_program_still_runs() {
    let mut module = box_module();
    Obfuscator::new()
        .add_protection(TypeScramble::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scramble_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Scramble.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Scramble.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet")
        .arg(dir.join("Scramble.dll"))
        .output()
    else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "scrambled exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ok\n");
}
