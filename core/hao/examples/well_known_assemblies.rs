//! Prints the assembly that defines each well-known catalog type, on .NET and on
//! .NET Framework, as the tab-separated table `tests/fixtures/well_known_assemblies.tsv`
//! checks the catalog against: `<full metadata name> <.NET assembly> <Framework assembly>`,
//! with `-` where the type isn't defined. Nested types are left out (they follow
//! their enclosing type).
//!
//! Usage: `cargo run -p hao --example well_known_assemblies -- <net-ref-dir> <framework-ref-dir>`
//! where `<net-ref-dir>` holds the .NET reference pack's assemblies
//! (`packs/Microsoft.NETCore.App.Ref/<version>/ref/net<version>`) and
//! `<framework-ref-dir>` the .NET Framework 4.8 reference assemblies (for example
//! Mono's `4.8-api`).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use hao::prelude::well_known::WellKnown;
use hao::prelude::*;

/// Every top-level type defined in the directory's assemblies, by full metadata
/// name, with the assemblies defining it.
fn defined_types(directory: &Path) -> HashMap<String, BTreeSet<String>> {
    let mut defined: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap_or_else(|e| panic!("reading {}: {e}", directory.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "dll"))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(module) = Module::from_path_no_resolve(&path) else {
            eprintln!("skipping {}: not a .NET assembly", path.display());
            continue;
        };
        let assembly = module.assembly_name();
        for ty in &module.types {
            let ty = ty.get();
            let full_name = if ty.namespace.is_empty() {
                ty.name.clone()
            } else {
                format!("{}.{}", ty.namespace, ty.name)
            };
            defined
                .entry(full_name)
                .or_default()
                .insert(assembly.clone());
        }
    }
    defined
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(net), Some(framework)) = (args.next(), args.next()) else {
        eprintln!("usage: well_known_assemblies <net-ref-dir> <framework-ref-dir>");
        std::process::exit(2);
    };
    let net = defined_types(Path::new(&net));
    let framework = defined_types(Path::new(&framework));
    let column = |defined: &HashMap<String, BTreeSet<String>>, full_name: &str| {
        defined.get(full_name).map_or_else(
            || "-".to_owned(),
            |assemblies| assemblies.iter().cloned().collect::<Vec<_>>().join(","),
        )
    };
    let mut rows: Vec<String> = WellKnown::all()
        .filter(|ty| ty.enclosing().is_none())
        .map(|ty| {
            let (namespace, name) = ty.metadata_full_name();
            let full_name = format!("{namespace}.{name}");
            let net = column(&net, &full_name);
            let framework = column(&framework, &full_name);
            format!("{full_name}\t{net}\t{framework}")
        })
        .collect();
    rows.sort();
    for row in rows {
        println!("{row}");
    }
}
