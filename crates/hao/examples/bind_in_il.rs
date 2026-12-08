//! Use a `#[derive(DotnetObject)]` type *inside* the IL macros: a `bind(T)`
//! argument whose .NET type and fields are resolved automatically, so a method
//! body can read/write them — and `construct` a bound object from a Rust value.
//! Run with: `cargo run -p hao --example bind_in_il`.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::il::OpCode;
use hao::prelude::*;

/// A Rust type bound to the in-module `Game.Player`.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
#[allow(dead_code)]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
}

fn main() -> hao::error::Result<()> {
    let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // The .NET type the Rust `Player` binds to.
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }?;

    // A `bind(Player)` argument: dotnet_class! resolves its .NET type, and the
    // body reads and writes `Health` by name — no hand-written token.
    let logic = hao::dotnet_class! { &mut module =>
        static class "Game".Logic {
            fn Heal(p: bind(Player)) -> () = managed {
                body {
                    let h: i32 = p.Health;
                    let bumped: i32 = h + 10;
                    p.Health = bumped;
                    return;
                }
            };
            // `construct(..)` builds a bound object from a Rust value.
            fn Fresh() -> object = managed {
                body {
                    let p: bind(Player) = construct(Player { health: 100 });
                    return p;
                }
            };
        }
    }?;

    for name in ["Heal", "Fresh"] {
        let method = logic.get().find_method(name).unwrap();
        let ops: Vec<OpCode> = method
            .get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .map(|i| i.opcode)
            .collect();
        println!("Game.Logic::{name} -> {ops:?}");
    }

    // The emitted field IL (ldfld/stfld/newobj) round-trips through a write/read.
    let bytes = module.write()?;
    let reread = Module::from_bytes(&bytes)?;
    println!(
        "round-tripped: {}",
        reread.find_method("Game.Logic", "Heal").is_some()
    );
    Ok(())
}
