//! Every method body in the installed shared framework's core library survives
//! `BlockGraph::from_body(..).to_body()` unchanged.

use hao::{dotnet::il::cfg::BlockGraph, Module};

#[test]
fn core_library_bodies_round_trip() {
    let Some(framework_dir) = hao::resolver::PathAssemblyResolver::find_framework_dir() else {
        eprintln!("no shared framework found (set DOTNET_ROOT); skipping");
        return;
    };
    let module =
        Module::from_path_no_resolve(framework_dir.join("System.Private.CoreLib.dll")).unwrap();
    let mut checked = 0;
    for method in module.iter_methods() {
        let method = method.get();
        let Some(body) = method.body.as_ref() else {
            continue;
        };
        let graph =
            BlockGraph::from_body(body).unwrap_or_else(|error| panic!("{}: {error}", method.name));
        let flattened = graph.to_body();
        // Compared by their debug form: a NaN constant isn't equal to itself.
        assert_eq!(
            format!("{:?}", flattened.instructions),
            format!("{:?}", body.instructions),
            "{}",
            method.name
        );
        assert_eq!(
            flattened.exception_handlers, body.exception_handlers,
            "{}",
            method.name
        );
        checked += 1;
    }
    assert!(checked > 10_000, "only {checked} bodies");
}
