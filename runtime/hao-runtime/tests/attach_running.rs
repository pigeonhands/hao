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
    let _runtime = Runtime::coreclr().unwrap();

    let (sender, receiver) = mpsc::channel();
    hao_runtime::attach::on_clr_init(move |host| {
        let delegate = host.create_delegate(
            "System.Private.CoreLib",
            "Internal.Runtime.InteropServices.ComponentActivator",
            "GetFunctionPointer",
        );
        let _ = sender.send(delegate.map(|pointer| pointer as usize));
    });
    let delegate = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("the callback ran");
    let pointer = delegate.expect("the captured host creates delegates");
    assert_ne!(pointer, 0);
}
