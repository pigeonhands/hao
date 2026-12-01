//! Loads an assembly and prints its types and constant field values, showcasing
//! the typed APIs: `use hao::prelude::*;`, `extends_system_type` (checked
//! well-known names instead of magic strings), and `Constant::decode` ->
//! `ConstantValue`.
//!
//! Usage: `cargo run --example load_module -- <assembly.dll>`

use hao::dotnet::entries::well_known::SystemType;
use hao::prelude::*;

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: load_module <assembly>");
    let module = Module::from_path(&path).unwrap();
    println!("loaded {}", module.name());

    for ty in module.all_types() {
        let ty = ty.get();
        let kind = if ty.is_enum() {
            "enum"
        } else if ty.extends_system_type(SystemType::Object) {
            "class"
        } else {
            "type"
        };
        println!("{kind} {}.{}", ty.namespace, ty.name);

        // Decode compile-time constants (enum members and `const` fields) into a
        // typed value, rather than hand-reading the raw blob.
        for field in &ty.fields {
            let field = field.get();
            if let Some(value) = field.constant.as_ref().and_then(Constant::decode) {
                println!("    {} = {value}", field.name);
            }
        }
    }
}
