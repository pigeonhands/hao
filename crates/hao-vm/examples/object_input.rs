//! Construct a VM object and pass it as a method argument, three ways:
//! `ObjectBuilder`, a raw `ObjectState` derived from a `TypeDef`, and
//! `#[derive(DotnetObject)]`. Each builds a `Counter { int N { get; } }` object
//! and runs the `N` getter on it. The module is built in memory with `hao` via
//! the `dotnet_class!` macro — no input file. Run with:
//! `cargo run -p hao-vm --example object_input`.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::entries::Entry;
use hao::prelude::*;
use hao_vm::{run_method, IntoVmObject, ObjectBuilder, ObjectState, Value};

/// Mirrors the in-module `Demo.Counter` type.
#[derive(DotnetObject)]
#[dotnet(name = "Demo.Counter")]
#[allow(non_snake_case)]
struct Counter {
    N: i32,
}

/// A module with `Demo.Counter { int N { get; set; } }`, declared with
/// `dotnet_class!`. The auto-property's backing field is `N` and its getter is
/// `get_N`.
fn counter_module() -> (Module, Entry<TypeDef>, Entry<Field>, Entry<Method>) {
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let class = hao::dotnet_class! { &mut module =>
        class "Demo".Counter {
            prop N: i32;
        }
    }
    .unwrap();
    let n = class.get().find_field("N").expect("backing field N");
    let get = class.get().find_method("get_N").expect("getter get_N");
    (module, class.into(), n, get)
}

fn main() {
    let (module, counter_ty, n_field, get) = counter_module();

    // 1. ObjectBuilder — set fields by name on the type.
    let built = ObjectBuilder::new(counter_ty.clone())
        .field_named("N", Value::I32(7))
        .expect("Counter has field N")
        .build();
    println!(
        "ObjectBuilder:  get_N() => {:?}",
        run_method(&get, &[built])
    );

    // 2. A raw ObjectState derived from the TypeDef, set a field by its entry,
    //    then convert into a Value::Object to pass as the receiver.
    let mut state = ObjectState::new(counter_ty);
    state.store(&n_field, Value::I32(9));
    let arg: Value = state.into_object();
    println!("ObjectState:    get_N() => {:?}", run_method(&get, &[arg]));

    // 3. #[derive(DotnetObject)] — a Rust struct resolved against the module.
    let counter = Counter { N: 42 };
    let arg = counter
        .into_vm_object(&module)
        .expect("Demo.Counter resolves");
    println!("derive:         get_N() => {:?}", run_method(&get, &[arg]));
}
