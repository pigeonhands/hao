//! Construct a VM object and pass it as a method argument, three ways:
//! `ObjectBuilder`, a raw `ObjectState` derived from a `TypeDef`, and
//! `#[derive(DotnetObject)]`. Each builds a `Counter { int N; int Get() => N; }`
//! object and runs `Get` on it. The module is built in memory with `hao` — no
//! input file. Run with: `cargo run -p hao-vm --example object_input`.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::entries::Entry;
use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, IntoVmObject, ObjectBuilder, ObjectState, Value};

/// Mirrors the in-module `Demo.Counter` type.
#[derive(DotnetObject)]
#[dotnet(name = "Demo.Counter")]
#[allow(non_snake_case)]
struct Counter {
    N: i32,
}

/// A module with `Demo.Counter { int N; int Get() => this.N; }`.
fn counter_module() -> (Module, Entry<TypeDef>, Entry<Field>, Entry<Method>) {
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Demo",
        "Counter",
        Some(object),
    ));
    let n = class.add_field(Field::new(
        FieldFlags::Public,
        "N",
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
                Instruction::new(OpCode::Ldfld, Operand::Token(n.clone().into())),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    (module, class, n, get)
}

fn main() {
    let (module, counter_ty, n_field, get) = counter_module();

    // 1. ObjectBuilder — set fields by name on the type.
    let built = ObjectBuilder::new(counter_ty.clone())
        .field_named("N", Value::I32(7))
        .expect("Counter has field N")
        .build();
    println!("ObjectBuilder:  Get() => {:?}", run_method(&get, &[built]));

    // 2. A raw ObjectState derived from the TypeDef, set a field by its entry,
    //    then convert into a Value::Object to pass as the receiver.
    let mut state = ObjectState::new(counter_ty);
    state.store(&n_field, Value::I32(9));
    let arg: Value = state.into_object();
    println!("ObjectState:    Get() => {:?}", run_method(&get, &[arg]));

    // 3. #[derive(DotnetObject)] — a Rust struct resolved against the module.
    let counter = Counter { N: 42 };
    let arg = counter
        .into_vm_object(&module)
        .expect("Demo.Counter resolves");
    println!("derive:         Get() => {:?}", run_method(&get, &[arg]));
}
