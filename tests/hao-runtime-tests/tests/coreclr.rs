#![cfg(hao_test_lib)]

mod common;

#[test]
fn coreclr_bindings() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = hao_runtime::Runtime::coreclr().unwrap();
    common::exercise(&runtime);
}

/// The bound assembly is found at compile time; where that was is the build
/// machine's business and doesn't belong in the binary.
#[test]
fn the_binary_does_not_name_where_the_bound_assembly_was_built() {
    // Put together at run time, so the test doesn't plant what it looks for.
    let built_at = ["TestLib", "TestLib.dll"].join(std::path::MAIN_SEPARATOR_STR);
    let binary = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert!(
        !binary
            .windows(built_at.len())
            .any(|window| window == built_at.as_bytes()),
        "the test binary contains a path ending in {built_at}"
    );
}
