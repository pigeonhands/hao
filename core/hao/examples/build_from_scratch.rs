//! Builds a minimal .NET assembly from nothing: a static class with one method
//! whose body is emitted instruction-by-instruction, then written to disk.
//!
//! Run with an output path (defaults to a temp file if none is given):
//!
//! ```sh
//! cargo run -p hao --example build_from_scratch -- MathUtil.dll
//! ```

use hao::prelude::{well_known::SystemType, *};

fn main() -> hao::error::Result<()> {
    // Where to write the assembly: the first CLI argument, or a temp file so the
    // example never hardcodes a machine path.
    let output = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("MathUtil.dll"));

    // A fresh module targeting .NET 9. Nothing is loaded from disk: the whole
    // assembly is assembled from the entries added below.
    let mut module = Module::new("MathUtil", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // Every type needs a base; import `System.Object` from the core library.
    let object = module.corlib_type(SystemType::Object)?;

    // A `static class MathUtil.Util` — abstract + sealed is how C# compiles a
    // `static class`, and it holds only static methods.
    let util = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "MathUtil",
        "Util",
        Some(object),
    ));

    // `public static int Add(int a, int b)`.
    let add = util.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Add",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
    ));

    // The method body, built with the `Emitter`: load both arguments, add them,
    // and return. (`ldarg 0`/`ldarg 1` are the two parameters, since the method
    // is static there is no implicit `this`.)
    add.get_mut().body = Some(Emitter::build(|e| {
        e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
    }));

    // Serialize the module to a PE image and save it.
    module.write_to_path(&output)?;
    println!("wrote {}", output.display());

    // Round-trip check: reload the bytes and confirm the method is there.
    let bytes = std::fs::read(&output).map_err(hao::error::HaoError::IoError)?;
    let reloaded = Module::from_bytes(&bytes)?;
    assert!(reloaded.find_method("MathUtil.Util", "Add").is_some());
    println!("verified: MathUtil.Util.Add round-trips");

    Ok(())
}
