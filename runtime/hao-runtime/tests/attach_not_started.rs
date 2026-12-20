#![cfg(all(feature = "coreclr", target_os = "linux", target_arch = "x86_64"))]

//! A CoreCLR that is loaded but not yet initialised has no usable host:
//! `on_clr_init` must wait for `coreclr_initialize` rather than run the
//! callback with a host object for a runtime that never started.

use std::{sync::mpsc, time::Duration};

fn coreclr_path() -> Option<std::path::PathBuf> {
    let frameworks = hao_runtime::find_dotnet_root()?
        .join("shared")
        .join("Microsoft.NETCore.App");
    std::fs::read_dir(frameworks)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("libcoreclr.so")))
        .find(|path| path.exists())
}

#[test]
fn on_clr_init_waits_while_the_runtime_is_only_loaded() {
    let Some(path) = coreclr_path() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    // Loaded, never initialised.
    let _coreclr = unsafe { native::Library::open(&path) }.unwrap();

    let (sender, receiver) = mpsc::channel();
    hao_runtime::attach::on_clr_init(move |_host| {
        let _ = sender.send(());
    });
    assert!(
        receiver.recv_timeout(Duration::from_secs(2)).is_err(),
        "the callback ran before the runtime started"
    );
}
