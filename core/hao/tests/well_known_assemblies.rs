//! Every well-known catalog type is referenced from the assembly that defines
//! it: the .NET reference assembly ([`WellKnown::module`]) and the .NET Framework
//! one ([`WellKnown::framework_module`]), checked against
//! `fixtures/well_known_assemblies.tsv`. Regenerate that list with the
//! `well_known_assemblies` example after adding catalog types.

use std::collections::HashMap;

use hao::prelude::well_known::WellKnown;

const LIST: &str = include_str!("fixtures/well_known_assemblies.tsv");

/// `full name -> (.NET assembly, Framework assembly)`; `None` where the
/// reference assemblies don't define the type.
fn defining_assemblies() -> HashMap<&'static str, (Option<&'static str>, Option<&'static str>)> {
    let defined = |column: &'static str| (column != "-").then_some(column);
    LIST.lines()
        .map(|line| {
            let mut columns = line.split('\t');
            let (Some(full_name), Some(net), Some(framework), None) = (
                columns.next(),
                columns.next(),
                columns.next(),
                columns.next(),
            ) else {
                panic!("malformed line {line:?}");
            };
            (full_name, (defined(net), defined(framework)))
        })
        .collect()
}

#[test]
fn catalog_types_come_from_their_defining_assembly() {
    let list = defining_assemblies();
    let mut wrong = Vec::new();
    for ty in WellKnown::all().filter(|ty| ty.enclosing().is_none()) {
        let (namespace, name) = ty.metadata_full_name();
        let full_name = format!("{namespace}.{name}");
        let Some(&(net, framework)) = list.get(full_name.as_str()) else {
            wrong.push(format!("{full_name}: not listed (regenerate the list)"));
            continue;
        };
        if let Some(net) = net {
            if ty.module().assembly_name() != net {
                wrong.push(format!(
                    "{full_name}: .NET {} != {net}",
                    ty.module().assembly_name()
                ));
            }
        }
        if let Some(framework) = framework {
            if ty.framework_module().assembly_name() != framework {
                wrong.push(format!(
                    "{full_name}: Framework {} != {framework}",
                    ty.framework_module().assembly_name()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The assembly `ty`'s reference is scoped to once imported into a new module.
fn referenced_from(runtime: hao::dotnet::module::TargetRuntime, ty: WellKnown) -> String {
    use hao::dotnet::entries::{ResolutionScope, TypeDefOrRef};
    use hao::prelude::*;
    let mut module = Module::new("Test", ModuleKind::Dll, runtime);
    let TypeDefOrRef::TypeRef(reference) = module.import_well_known_type(ty).unwrap() else {
        panic!("{ty:?} imported as a reference");
    };
    let scope = reference.get().scope.clone();
    match scope {
        Some(ResolutionScope::AssemblyRef(assembly)) => assembly.get().name.clone(),
        other => panic!("{ty:?}: scope {other:?}"),
    }
}

#[test]
fn types_import_from_the_target_runtimes_assembly() {
    use hao::dotnet::module::TargetRuntime::{NetCore, NetFramework};
    use hao::prelude::well_known::{
        SystemCollectionsGenericType, SystemLinqType, SystemThreadingType, SystemType,
    };
    let hash_set = SystemCollectionsGenericType::HashSet_1.into();
    let queue = SystemCollectionsGenericType::Queue_1.into();
    let list = SystemCollectionsGenericType::List_1.into();
    let thread = SystemThreadingType::Thread.into();
    let enumerable = SystemLinqType::Enumerable.into();
    let uri = SystemType::Uri.into();
    for (ty, net, framework) in [
        (hash_set, "System.Collections", "System.Core"),
        (queue, "System.Collections", "System"),
        (list, "System.Collections", "mscorlib"),
        (thread, "System.Threading.Thread", "mscorlib"),
        (enumerable, "System.Linq", "System.Core"),
        (uri, "System.Runtime", "System"),
    ] {
        assert_eq!(referenced_from(NetCore(9), ty), net, "{ty:?}");
        assert_eq!(referenced_from(NetFramework, ty), framework, "{ty:?}");
    }
}

#[test]
fn a_custom_assembly_is_referenced_on_every_runtime() {
    use hao::dotnet::entries::{ResolutionScope, TypeDefOrRef};
    use hao::dotnet::module::TargetRuntime::{NetCore, NetFramework};
    use hao::prelude::*;
    for runtime in [NetCore(9), NetFramework] {
        let mut module = Module::new("Test", ModuleKind::Dll, runtime);
        let TypeDefOrRef::TypeRef(reference) = module
            .import_type_in(("Game", "Player"), "Assembly-CSharp")
            .unwrap()
        else {
            panic!("a type reference");
        };
        let scope = reference.get().scope.clone();
        let Some(ResolutionScope::AssemblyRef(assembly)) = scope else {
            panic!("an assembly scope");
        };
        assert_eq!(assembly.get().name, "Assembly-CSharp", "{runtime:?}");
    }
}
