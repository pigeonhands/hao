#![cfg(feature = "coreclr")]

//! `set_runtime` keeps the first runtime it is given, for `runtime()` to
//! return everywhere.

use hao_runtime::{Error, Runtime};

#[test]
fn the_first_runtime_stored_is_the_one_handed_back() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    assert!(matches!(hao_runtime::runtime(), Err(Error::NotFound(_))));

    let runtime = Runtime::coreclr().unwrap();
    assert!(hao_runtime::set_runtime(runtime.clone()).is_ok());
    let stored = hao_runtime::runtime().unwrap();
    assert_eq!(stored.dotnet_major(), runtime.dotnet_major());

    // A second one is given back, and the first stays.
    assert!(hao_runtime::set_runtime(runtime).is_err());
    assert!(std::ptr::eq(stored, hao_runtime::runtime().unwrap()));
}
