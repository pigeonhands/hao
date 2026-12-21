//! Keeping every top-level type name unique, so a run over already-obfuscated
//! input still produces valid metadata.

use std::collections::HashSet;

use hao::prelude::*;

/// Renames top-level types that share a `(namespace, name)` so each is unique.
///
/// Every protection injects runtime types with fixed names (`HaoStrings`,
/// `HaoProxies`, `HaoVm`, …). Obfuscating a module that already carries them —
/// a second pass over hao-obf's own output — adds the same names again, leaving
/// two top-level types with one `(namespace, name)`: metadata the runtime
/// rejects. Each collision after the first keeps its namespace and takes a
/// fresh name (`HaoStrings_1`, …).
///
/// IL references a type by handle, not by name, so renaming leaves the code
/// that uses it correct. A module with no collisions — any first pass — is left
/// exactly as it was.
///
/// Only top-level types are considered: injected types are top-level, and
/// nested types are unique within their declaring type by construction.
pub(crate) fn make_top_level_names_unique(module: &mut Module) {
    // Every top-level name in use, so a fresh name avoids all of them (including
    // ones not yet reached in the walk).
    let mut in_use: HashSet<(String, String)> = module
        .types
        .iter()
        .map(|ty| {
            let ty = ty.get();
            (ty.namespace.clone(), ty.name.clone())
        })
        .collect();

    let mut seen: HashSet<(String, String)> = HashSet::new();
    for ty in module.types.iter() {
        let key = {
            let ty = ty.get();
            (ty.namespace.clone(), ty.name.clone())
        };
        if seen.insert(key.clone()) {
            continue;
        }
        // A second (or later) type of this name: give it a fresh one.
        let (namespace, base) = key;
        let fresh = (1..)
            .map(|suffix| format!("{base}_{suffix}"))
            .find(|name| !in_use.contains(&(namespace.clone(), name.clone())))
            .expect("some suffix is unused");
        in_use.insert((namespace.clone(), fresh.clone()));
        seen.insert((namespace, fresh.clone()));
        ty.get_mut().name = fresh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top_level(module: &Module) -> Vec<(String, String)> {
        module
            .types
            .iter()
            .map(|ty| {
                let ty = ty.get();
                (ty.namespace.clone(), ty.name.clone())
            })
            .collect()
    }

    #[test]
    fn a_collision_is_renamed_the_rest_left_alone() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(well_known::SystemType::Object).unwrap();
        let add = |module: &mut Module, name: &str| {
            module.add_type(TypeDef::new_static_class("", name, object.clone()));
        };
        add(&mut module, "HaoStrings");
        add(&mut module, "Program");
        add(&mut module, "HaoStrings");
        // The suffix a bump would pick is already taken, so it skips past it.
        add(&mut module, "HaoStrings_1");

        make_top_level_names_unique(&mut module);
        assert_eq!(
            top_level(&module),
            [
                // `Module::new` creates the `<Module>` type.
                ("", "<Module>"),
                ("", "HaoStrings"),
                ("", "Program"),
                ("", "HaoStrings_2"),
                ("", "HaoStrings_1"),
            ]
            .map(|(ns, n)| (ns.to_string(), n.to_string()))
        );
    }

    #[test]
    fn no_collision_changes_nothing() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(well_known::SystemType::Object).unwrap();
        for name in ["A", "B", "C"] {
            module.add_type(TypeDef::new_static_class("", name, object.clone()));
        }
        let before = top_level(&module);
        make_top_level_names_unique(&mut module);
        assert_eq!(top_level(&module), before);
    }
}
