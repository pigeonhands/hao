//! Patches the IL of the sample assembly and writes a new assembly.
//!
//! ```sh
//! core/hao/tests/fixtures/build.sh
//! cargo run --example patch_method -- core/hao/tests/fixtures/out/Sample.dll out/Sample.dll
//! cp core/hao/tests/fixtures/out/Sample.runtimeconfig.json out/
//! dotnet out/Sample.dll
//! ```

use hao::dotnet::csharp::WriteCSharp;
use hao::prelude::well_known::{ConsoleMethod, SystemType};
use hao::prelude::*;

fn main() -> hao::error::Result<()> {
    let mut args = std::env::args().skip(1);
    let (input, output) = match (args.next(), args.next()) {
        (Some(i), Some(o)) => (i, o),
        _ => panic!("usage: patch_method <Sample.dll> <output.dll>"),
    };
    let mut module = Module::from_path_no_resolve(&input)?;

    let add = module.find_method("Sample.Calc", "Add").expect("Calc.Add");
    println!("before:\n{}", add.get().body.as_ref().unwrap().csharp());

    add.edit_body(|body| {
        // a + b  ->  a * b
        let index = body.position(|i| i.opcode == OpCode::Add).unwrap();
        body.instructions[index] = Instruction::simple(OpCode::Mul);

        // Console.WriteLine("Add called") at the start of the method, as the IL
        // macro rather than hand-written instructions: `il_emit!` resolves the
        // BCL call against the module and splices in through `insert_with`.
        body.insert_with(0, |e| {
            hao::il_emit! {
                emitter: e,
                module: &mut module,
                import { class SystemType::Console { ConsoleMethod::WriteLineStr } }
                body { Console.WriteLineStr("Add called"); },
            }
        })
    })
    .expect("Calc.Add has a body")?;
    println!("after:\n{}", add.get().body.as_ref().unwrap().csharp());

    let main = module.entry_point.clone().expect("entry point");
    main.edit_body(|body| {
        body.replace_operand(
            &"Hello from hao".into(),
            "Hello from a patched assembly".into(),
        )
    });

    if let Some(dir) = std::path::Path::new(&output).parent() {
        std::fs::create_dir_all(dir).ok();
    }
    module.write_to_path(&output)?;
    println!("wrote {}", output);
    Ok(())
}
