//! `#[derive(DotnetObject)]` maps a Rust struct to a named .NET type; passing an
//! instance to the VM resolves the type from the loaded module and runs the
//! method on it.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, IntoVmObject, Value};

/// Mirrors the in-module `Game.Box` type.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Box")]
#[allow(non_snake_case)]
struct Box {
    V: i32,
}

/// A module with `Game.Box { int V; int Get() => this.V; }`.
fn module_with_box() -> (Module, Entry<Method>) {
    let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Game",
        "Box",
        Some(object),
    ));
    let v = class.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, Operand::Token(v.into())),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    (module, get)
}

#[test]
fn dotnet_object_is_resolved_and_run() {
    let (module, get) = module_with_box();
    let boxed = Box { V: 42 };
    // Type resolved from the module here, at the point of use as an argument.
    let this = boxed.into_vm_object(&module).expect("Game.Box resolves");
    assert_eq!(run_method(&get, &[this]), Some(Value::I32(42)));
}

#[test]
fn dotnet_object_unknown_type_is_none() {
    // A module without `Game.Box` can't resolve the object.
    let empty = Module::new("Empty", ModuleKind::Dll, TargetRuntime::NetCore(9));
    assert!(Box { V: 1 }.into_vm_object(&empty).is_none());
}
