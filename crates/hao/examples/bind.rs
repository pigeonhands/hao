//! Use a `#[derive(DotnetObject)]` Rust type inside the IL macros: a `bind(T)`
//! argument whose .NET type and fields resolve from the Rust type — read and
//! written in the body — plus `new(..)` to construct one, then write the
//! assembly. Run with: `cargo run -p hao --example bind`.

use hao::dotnet::bind::DotnetObject;
use hao::prelude::*;

/// The Rust type bound to the in-module `Game.Player`.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
#[allow(dead_code)]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
}

fn main() -> hao::error::Result<()> {
    let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // The .NET type `Player` binds to.
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }?;

    // Methods that take a bound `Player`: `dotnet_class!` resolves its .NET type
    // and `Health` field from the Rust type, so the bodies read/write the field
    // and `new` a value — no hand-written tokens.
    hao::dotnet_class! { &mut module =>
        static class "Game".Logic {
            fn Heal(p: bind(Player)) -> () = managed {
                body {
                    let h: i32 = p.Health;
                    p.Health = h + 10;
                    return;
                }
            };
            fn Fresh() -> bind(Player) = managed {
                body {
                    let p: bind(Player) = new(Player { health: 100 });
                    return p;
                }
            };
        }
    }?;

    let bytes = module.write()?;
    println!("wrote Game.dll: {} bytes", bytes.len());
    Ok(())
}
