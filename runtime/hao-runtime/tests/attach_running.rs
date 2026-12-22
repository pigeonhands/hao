#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Attach-time capture: once a CoreCLR is running in the process,
//! `on_clr_init` must hand its callback a host that can actually create
//! delegates (not a fresh, never-started host object).

use std::{sync::mpsc, time::Duration};

use hao_runtime::Runtime;

#[test]
fn on_clr_init_after_startup_gets_a_working_host() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    // Stands in for the game: the runtime is up before the mod registers.
    let runtime = Runtime::coreclr().unwrap();

    let (sender, receiver) = mpsc::channel();
    hao_runtime::attach::on_clr_init(move |host| {
        let delegate = host.create_delegate(
            "System.Private.CoreLib",
            "Internal.Runtime.InteropServices.ComponentActivator",
            "GetFunctionPointer",
        );
        // The .NET version is read off the runtime that is loaded.
        let attached_major = host
            .attach_detected()
            .map(|attached| attached.dotnet_major());
        let _ = sender.send((delegate, attached_major));
    });
    let (delegate, attached_major) = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("the callback ran");
    let pointer = delegate.expect("the captured host creates delegates");
    assert_ne!(pointer, 0);
    assert_eq!(
        attached_major.expect("attaches without being told the version"),
        runtime.dotnet_major()
    );

    // A method that isn't there is an error to match on, not text.
    let (sender, receiver) = mpsc::channel();
    hao_runtime::attach::on_clr_init(move |host| {
        let _ = sender.send(host.create_delegate("System.Private.CoreLib", "No.Such", "Method"));
    });
    assert!(matches!(
        receiver.recv_timeout(Duration::from_secs(30)),
        Ok(Err(hao_runtime::Error::Host {
            function: "coreclr_create_delegate",
            ..
        }))
    ));
}
