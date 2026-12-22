//! Proof that we can call managed code in the game via the CoreCLR attach:
//! capture the host, attach hao's runtime (to whichever .NET the game runs),
//! then JIT and call `System.Environment.get_ProcessId` — a corlib static with
//! a primitive return, so it needs no GodotSharp or running engine. Its result
//! should equal the process id, which proves the whole call path works.
//!
//! ```sh
//! cargo build --release -p hao-godot --example call
//! # Launch options (run from a terminal to see logs):
//! #   LD_PRELOAD=/path/to/target/release/examples/libcall.so %command%
//! ```

#[used]
#[link_section = ".init_array"]
static LOAD: extern "C" fn() = load;

extern "C" fn load() {
    hao_godot::init_logging();
    tracing::info!("call mod loaded (LD_PRELOAD); waiting for CoreCLR");
    hao_godot::on_clr_init(|host| {
        if let Err(e) = call(host) {
            tracing::error!("call failed: {e}");
        }
    });
}

fn call(host: hao_godot::ClrHost) -> Result<(), String> {
    // This runs on a background thread right after capture, while the game is
    // still starting. Wait for it to settle before touching managed code. (A
    // mod that calls the engine does so from the main thread instead: see
    // `hao_godot::lifecycle`.)
    std::thread::sleep(std::time::Duration::from_secs(10));

    tracing::info!("attaching hao runtime to the game's CoreCLR");
    let runtime = host.attach_detected().map_err(|e| e.to_string())?;

    tracing::info!("resolving System.Environment.get_ProcessId");
    let pointer = runtime
        .method_pointer(
            "System.Private.CoreLib",
            "System.Environment",
            "get_ProcessId",
        )
        .map_err(|e| e.to_string())?;

    // `invoke` makes the transition into managed code that a thread the
    // runtime didn't start needs, and reports a managed exception as an error.
    // SAFETY: `static int get_ProcessId()` takes no arguments.
    let managed_pid =
        unsafe { runtime.invoke(pointer as usize, &[]) }.map_err(|e| e.to_string())? as u32;
    let native_pid = std::process::id();
    tracing::info!(
        "managed Environment.ProcessId = {managed_pid}, native pid = {native_pid} — {}",
        if managed_pid == native_pid {
            "MATCH: calling the game's managed code from Rust works"
        } else {
            "mismatch"
        }
    );
    Ok(())
}
