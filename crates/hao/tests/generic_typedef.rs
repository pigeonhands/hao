//! Feasibility spike: hao can emit a *from-scratch* generic type definition
//! (`` Box`1<T> `` with a `T` field) and reference an instantiation (`Box<int>`),
//! and the result actually loads and runs under the .NET runtime.
//!
//! The writer's GenericParam-owned-by-TypeDef path and `Var`-typed field
//! signatures were implemented but never exercised by creating a generic type;
//! this proves them end to end (gating the type-level TypeScramble work).

use std::process::Command;

use hao::dotnet::il::{Instruction, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// `` public class Box`1<T> { public T Value; public Box(T v){ Value = v; }
///    public T Get() => Value; } `` plus `Main` printing `new Box<int>(42).Get()`.
fn box_module() -> Module {
    let mut module = Module::new("GenBox", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let write_line_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    // class Box`1<T> : object
    let box_ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Box`1",
        Some(object.clone()),
    ));
    box_ty
        .get_mut()
        .generic_params
        .push(Entry::new(GenericParam {
            number: 0,
            flags: Default::default(),
            name: "T".into(),
            constraints: Vec::new(),
            custom_attributes: Vec::new(),
        }));
    // public T Value;  (field type is the type generic param !0)
    let value = box_ty.add_field(Field::new(
        FieldFlags::Public,
        "Value",
        FieldSig {
            ty: TypeSig::Var(0),
        },
    ));
    // public Box(T v) { base(); Value = v; }
    let box_ctor = box_ty.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::Var(0)]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor));
            e.ldarg(0).ldarg(1).stfld(value.clone());
            e.ret();
        })),
    );
    // public T Get() => Value;
    box_ty.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldfld(value.clone()).ret();
        })),
    );

    // References to the instantiation Box<int>.
    let box_int =
        module.import_generic_instance(TypeDefOrRef::TypeDef(box_ty.clone()), vec![TypeSig::INT32]);
    let _ = box_ctor; // the in-module ctor; we call it through the instantiation
    let box_int_ctor = module
        .import_method_on(
            &box_int,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::Var(0)]),
        )
        .unwrap();
    let box_int_get = module
        .import_method_on(
            &box_int,
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        )
        .unwrap();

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
            e.ldc_i4(42);
            e.emit(Instruction::new(
                OpCode::Newobj,
                Operand::Token(box_int_ctor),
            )); // new Box<int>(42)
            e.emit(Instruction::new(OpCode::Call, Operand::Token(box_int_get))); // .Get()
            e.emit(Instruction::call(write_line_int));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn run(module: &Module, name: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("GenBox.dll"), &data).unwrap();
    std::fs::write(
        dir.join("GenBox.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join("GenBox.dll"))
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
fn builds_a_generic_type_definition() {
    let module = box_module();
    let box_ty = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "Box`1")
        .unwrap();
    let box_ty = box_ty.get();
    assert_eq!(box_ty.generic_params.len(), 1, "one type generic param");
    let value = box_ty.find_field("Value").unwrap();
    assert!(
        matches!(value.get().signature.ty, TypeSig::Var(0)),
        "the field type is the type generic param !0, got {:?}",
        value.get().signature.ty
    );
}

#[test]
fn generic_type_runs_under_dotnet() {
    let module = box_module();
    match run(&module, "generic_typedef") {
        Some(stdout) => assert_eq!(stdout, "42\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}
