//! Bind Rust values to .NET objects with [`hao::dotnet::bind`] — the generic
//! "describe a .NET object" interface, independent of any consumer.
//!
//! `#[derive(DotnetObject)]` turns a Rust value into a `DotnetInstance`: a .NET
//! type full-name plus its field values. That description is plain data; this
//! example inspects it and then resolves it against a module built with `hao`.
//! A consumer like `hao-vm` takes the same description further — materializing a
//! live object and running methods on it (see that crate's `object_input`
//! example). Run with: `cargo run -p hao --example bind`.

use hao::dotnet::bind::{DotnetObject, DotnetValue};
use hao::prelude::*;

/// A Rust value bound to the .NET type `Game.Point`.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Point")]
struct Point {
    #[dotnet(rename = "X")]
    x: i32,
    #[dotnet(rename = "Y")]
    y: i32,
}

/// A Rust value bound to `Game.Player`. `Position` is itself a bound object, so
/// the description nests.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
    #[dotnet(rename = "Name")]
    name: String,
    #[dotnet(rename = "Position")]
    position: DotnetValue,
}

fn main() -> hao::error::Result<()> {
    // 1. The derive *describes* a Rust value as a `DotnetInstance` — a .NET type
    //    full-name plus its field values. Pure data; no module involved yet.
    let player = Player {
        health: 100,
        name: "hero".into(),
        position: Point { x: 3, y: 4 }.dotnet_object().into(),
    };
    let instance = player.dotnet_object();

    println!("described {}:", instance.type_name);
    for (field, value) in &instance.fields {
        println!("  {field} = {value:?}");
    }

    // 2. The description is consumer-agnostic. Resolve it against a module built
    //    with `hao` (a `Module::from_path(..)` would work the same): confirm the
    //    named type exists and carries every field the description names.
    let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    hao::dotnet_class! { &mut module =>
        class "Game".Point { field X: i32; field Y: i32; }
    }?;
    let player_ty = hao::dotnet_class! { &mut module =>
        class "Game".Player {
            field Health: i32;
            field Name: string;
            field Position: object;
        }
    }?;

    println!(
        "\nresolved {} against the module:",
        player_ty.get().full_name()
    );
    for (field, _) in &instance.fields {
        let present = player_ty
            .get()
            .fields
            .iter()
            .any(|f| f.get().name == *field);
        println!(
            "  field {field}: {}",
            if present { "present" } else { "MISSING" }
        );
    }

    Ok(())
}
