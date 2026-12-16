//! Build a method with the new bound-arg macro forms — `new(..)` to construct a
//! `#[derive(DotnetObject)]` type, plus field read and a field-write binop — and
//! run it in the hao-vm interpreter. No input file and no `dotnet`: the VM
//! executes the emitted `newobj`/`ldfld`/`stfld` directly. Run with:
//! `cargo run -p hao-vm --example bind_vm`.

use hao::dotnet::bind::DotnetObject;
use hao::prelude::*;
use hao_vm::{run_method, Value};

/// The Rust type bound to the in-module `Game.Player`.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
#[allow(dead_code)]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
}

fn main() {
    let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // The .NET type `Player` binds to.
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }
    .unwrap();

    // static int Run() {
    //     var p = new Player { Health = 5 };   // new(..)
    //     p.Health = p.Health + 10;            // field read + field-write binop
    //     return p.Health;
    // }
    let logic = hao::dotnet_class! { &mut module =>
        static class "Game".Logic {
            fn Run() -> i32 = managed {
                body {
                    let p: bind(Player) = new(Player { health: 5 });
                    let h: i32 = p.Health;
                    p.Health = h + 10;
                    let out: i32 = p.Health;
                    return out;
                }
            };
        }
    }
    .unwrap();

    // Run it in the VM — the interpreter constructs the object and executes the
    // field IL, no dotnet involved.
    let run = logic.get().find_method("Run").unwrap();
    let result = run_method(&run, &[]);
    println!("Game.Logic::Run() in the VM => {result:?}");
    assert_eq!(result, Some(Value::I32(15)));
}
