//! Prints how some of the framework's compiled methods are called: which
//! arguments they take, structs by value included, asked of the running
//! runtime with `Runtime::native_signature`.
//!
//! ```sh
//! cargo run -p hao-runtime --example native_signature
//! ```

use hao_runtime::Runtime;

fn main() -> hao_runtime::Result<()> {
    let runtime = Runtime::coreclr()?;
    // Each has overloads: an address is in one of them.
    for (type_name, method, parameters) in [
        (
            "System.Decimal",
            "Add",
            &["System.Decimal", "System.Decimal"][..],
        ),
        ("System.String", "Concat", &["string", "string"]),
        ("System.TimeSpan", "FromSeconds", &["double"]),
        ("System.Math", "Max", &["float", "float"]),
    ] {
        let code = runtime.find_method_from_loaded_sig(
            "System.Private.CoreLib",
            type_name,
            method,
            parameters,
        )? as usize;
        let signature = runtime.native_signature(code)?;
        println!("{type_name}::{method}: {signature}");
    }
    Ok(())
}
