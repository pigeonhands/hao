//! Obfuscate a .NET assembly with TypeScramble at a chosen aggression level.
//!
//! ```text
//! cargo run --example obfuscate -- <in.dll> <out.dll> [conservative|moderate|aggressive|max]
//! ```
//! Inspect the result with `cargo run --example dump_csharp -- <out.dll>`.
use hao::prelude::*;
use hao_obf::protections::typescramble::{Aggression, TypeScramble};
use hao_obf::Obfuscator;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let level = match a.get(3).map(|s| s.as_str()) {
        Some("moderate") => Aggression::Moderate,
        Some("aggressive") => Aggression::Aggressive,
        Some("max") | None => Aggression::Max,
        _ => Aggression::Conservative,
    };
    let mut m = Module::from_path_no_resolve(&a[1]).unwrap();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(level))
        .obfuscate(&mut m)
        .unwrap();
    std::fs::write(&a[2], m.write().unwrap()).unwrap();
    eprintln!("wrote {} at {:?}", a[2], level);
}
