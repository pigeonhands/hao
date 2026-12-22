//! Per-frame lifecycle callbacks on Godot's main thread.
//!
//! Three setup paths, in order of preference:
//!
//! **Path A — SceneTree hook** ([`hook_scene_tree`]): rewrites
//! `SceneTree.InvokeGodotClassMethod` (the method the engine calls the tree's
//! per-frame notifications through) in GodotSharp via IL patching — works for
//! any Godot game with no game-specific knowledge. Call early (before
//! GodotSharp loads). Native code patching is only a fallback: when the
//! assembly was already loaded (DLL injection), [`ensure_scene_tree_pump`]
//! hooks the JIT'd method, and when the IL rewrite fails the method is
//! hooked once GodotSharp has loaded.
//!
//! **Path B — IL rewrite** ([`intercept_process`]): splices a P/Invoke
//! into a game type's `_Process` before the assembly loads. Must be called
//! during [`on_clr_init`](crate::on_clr_init), before `host.attach()`.
//!
//! **Path C — JIT hook** ([`start_pump`]): hooks an already-JIT'd native
//! function pointer. Use when you have a resolved method pointer that runs
//! on the game thread each frame.
//!
//! Once any path is set up, [`on_process`] registers per-frame
//! callbacks, and [`crate::dispatch`] runs what was queued each frame.
//! Only one native pump hook is ever installed; set up a single path so
//! callbacks run once per frame.
//!
//! Callbacks and queued closures run inside `catch_unwind`: a Rust panic is
//! logged and the frame carries on.
//!
//! # Where callbacks run
//!
//! Paths A and B reach the pump through a P/Invoke (the import the rewritten
//! method calls, or the managed stub of
//! [`Runtime::hook_method`](hao_runtime::Runtime::hook_method)), so the
//! thread is outside managed code, in preemptive GC mode: a
//! [`Binding`](hao_runtime::Binding) call made from a callback enters managed
//! code through the runtime's invoke helpers, which report a managed
//! exception as [`Error::Managed`](hao_runtime::Error::Managed), and the
//! collector is free to move objects between two calls. An object address a
//! call returned is therefore only good until the next call; keep objects in
//! an [`ObjectHandle`](hao_runtime::ObjectHandle) instead (see
//! [`engine`](crate::engine#objects-between-calls)).
//!
//! Path C patches compiled code directly, so its callbacks run in cooperative
//! mode, in a frame the collector can't see past; see [`start_pump`].

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};

use crate::dispatch::main_thread_queue;

type Callback = Arc<dyn Fn() + Send + Sync>;

/// The per-frame callbacks, replaced as a whole when one is added so a frame
/// takes them with one reference count.
static CALLBACKS: Mutex<Option<Arc<[Callback]>>> = Mutex::new(None);
static PUMP_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static SCENE_TREE_REQUESTED: AtomicBool = AtomicBool::new(false);
static SCENE_TREE_PATCHED: AtomicBool = AtomicBool::new(false);
static TICK_LOGGED: AtomicBool = AtomicBool::new(false);
/// Address hooked by [`start_pump`], [`SCENE_TREE_PUMP`] for the hook on
/// `SceneTree`, or 0 while no native pump is installed.
static NATIVE_PUMP_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Claims [`NATIVE_PUMP_ADDR`] for the hook that names its method. No method is
/// at this address.
#[cfg(target_arch = "x86_64")]
const SCENE_TREE_PUMP: usize = 1;

use crate::engine::GodotType;

hao_runtime::bindings! {
    SCENE_TREE_INVOKE: GodotType::SceneTree, "InvokeGodotClassMethod" 3;
}

/// Returns `true` after [`shutdown`] has been called.
pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Relaxed)
}

/// Stops the lifecycle for good: per-frame callbacks no longer run, and
/// [`crate::dispatch`] accepts nothing more. Closures still queued are run if
/// this is called on the main thread and dropped otherwise, so no
/// [`dispatch::call`](crate::dispatch::call) is left waiting. Call from a
/// cleanup handler to prevent crashes during engine teardown.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Relaxed);
    main_thread_queue().shut_down();
}

/// Returns `true` once a pump is installed: a rewrite of
/// [`hook_scene_tree`] or [`intercept_process`] was applied, or a native hook
/// of [`ensure_scene_tree_pump`] or [`start_pump`] is in place.
pub fn is_pump_active() -> bool {
    PUMP_ACTIVE.load(Ordering::Relaxed)
}

/// Records that something calls [`tick`] every frame, so the dispatch queue
/// accepts work.
fn mark_pump_active() {
    PUMP_ACTIVE.store(true, Ordering::SeqCst);
    main_thread_queue().mark_pump_installed();
}

/// Whether the calling thread is Godot's main thread. Known once the pump
/// has run a frame; `false` before then.
pub fn is_main_thread() -> bool {
    main_thread_queue().is_main_thread()
}

/// Runs `callback` once per frame on the game's main thread. A panic in
/// `callback` is caught and logged; the remaining callbacks still run.
pub fn on_process(callback: impl Fn() + Send + Sync + 'static) {
    let mut callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
    // Callbacks are added a handful of times and read every frame: the list
    // is rebuilt here so that a frame only clones one `Arc`.
    let mut all: Vec<Callback> = callbacks.as_deref().unwrap_or_default().to_vec();
    all.push(Arc::new(callback));
    *callbacks = Some(all.into());
}

// ── pump core ──────────────────────────────────────────────────────────

fn tick() {
    let queue = main_thread_queue();
    // Before the callbacks, so a `dispatch::call` one of them makes runs
    // inline.
    queue.set_main_thread();
    if !TICK_LOGGED.swap(true, Ordering::Relaxed) {
        tracing::info!("lifecycle: tick() called for the first time");
    }
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return;
    }
    let callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for callback in callbacks.iter().flat_map(|callbacks| callbacks.iter()) {
        if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback())) {
            tracing::error!("lifecycle callback panicked: {panic:?}");
        }
    }
    queue.pump();
}

// ── Path A: SceneTree hook ─────────────────────────────────────────────

/// Sets up a lifecycle pump on `SceneTree.InvokeGodotClassMethod` from
/// GodotSharp, which the engine calls for the tree's per-frame notifications.
///
/// On platforms with assembly interception (unix), this rewrites the
/// method's IL to include a P/Invoke call to [`hao_godot_tick`] — the
/// same mechanism as [`intercept_process`], but hardcoded for the
/// engine's own SceneTree. Call **before** GodotSharp loads (from your
/// library constructor or `on_clr_init` before `host.attach()`).
///
/// After CLR attach, call [`ensure_scene_tree_pump`] (or have your init
/// code call it) to fall back to native code patching if the IL rewrite
/// can't fire (e.g. DLL injection where GodotSharp was already loaded,
/// or platforms without assembly interception). If the rewrite itself
/// fails, the native hook is installed once GodotSharp has loaded.
///
/// `lib_name` is the native library exporting `hao_godot_tick` (usually
/// the `LD_PRELOAD` path or DLL name).
pub fn hook_scene_tree(lib_name: &str) {
    SCENE_TREE_REQUESTED.store(true, Ordering::SeqCst);

    #[cfg(all(unix, target_arch = "x86_64"))]
    {
        let ty = GodotType::SceneTree.full_name().to_string();
        let method = "InvokeGodotClassMethod".to_string();
        let lib = lib_name.to_string();

        hao_runtime::rewrite::intercept_assembly("GodotSharp.dll", move |bytes| {
            let result =
                hao_runtime::rewrite::patch_call(bytes, &ty, &method, &lib, "hao_godot_tick");
            match &result {
                Ok(_) => {
                    tracing::info!("lifecycle: GodotSharp.dll IL rewrite succeeded");
                    mark_scene_tree_patched();
                }
                Err(e) => {
                    tracing::error!(
                        "lifecycle: GodotSharp.dll IL rewrite failed: {e}; \
                         falling back to a native hook once it has loaded"
                    );
                    deferred_native_hook();
                }
            }
            result
        });
        tracing::info!(
            "lifecycle: will patch Godot.SceneTree::InvokeGodotClassMethod \
             in GodotSharp.dll to call hao_godot_tick"
        );
    }

    let _ = lib_name;
}

/// Records that the GodotSharp IL rewrite succeeded: the rewritten method
/// calls [`hao_godot_tick`] itself, so no native hook is needed.
#[cfg(any(test, all(unix, target_arch = "x86_64")))]
fn mark_scene_tree_patched() {
    SCENE_TREE_PATCHED.store(true, Ordering::SeqCst);
    mark_pump_active();
}

/// Spawns a thread that waits for the runtime and GodotSharp to be fully
/// loaded, then installs the native hook. Called from the rewrite callback
/// when the IL rewrite failed; it runs during the assembly's `open()`, so
/// the method isn't JIT'd yet.
#[cfg(all(unix, target_arch = "x86_64"))]
fn deferred_native_hook() {
    fn diag(msg: &str) {
        tracing::debug!("lifecycle: {msg}");
    }

    std::thread::spawn(|| {
        diag("deferred_native_hook thread started");
        for i in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            match crate::runtime() {
                Ok(rt) => match SCENE_TREE_INVOKE.resolve(rt) {
                    Ok(ptr) => {
                        diag(&format!("resolved at {ptr:#x} after {i} attempts"));
                        match hook_scene_tree_method(rt) {
                            Ok(()) => diag("native hook installed!"),
                            Err(e) => diag(&format!("native hook failed: {e}")),
                        }
                        return;
                    }
                    Err(e) => {
                        if i == 0 {
                            diag(&format!("resolve attempt {i}: {e}"));
                        }
                    }
                },
                Err(e) => {
                    if i == 0 {
                        diag(&format!("runtime not available: {e}"));
                    }
                }
            }
        }
        diag("TIMED OUT after 5s — native hook NOT installed");
    });
}

/// Ensures the SceneTree lifecycle pump is running after CLR attach.
///
/// Does nothing when the IL rewrite from [`hook_scene_tree`] already
/// installed the pump. Otherwise, if GodotSharp is loaded, hooks the compiled
/// method with [`Runtime::hook_method`](hao_runtime::Runtime::hook_method), so
/// callbacks run outside managed code as they do from the rewrite. If it isn't loaded yet and the IL rewrite is still
/// pending (the `LD_PRELOAD` path on unix), returns `Ok` and leaves the
/// pump to the rewrite.
#[cfg(target_arch = "x86_64")]
pub fn ensure_scene_tree_pump(runtime: &hao_runtime::Runtime) -> hao_runtime::Result<()> {
    ensure_scene_tree_pump_with(
        || SCENE_TREE_INVOKE.resolve(runtime),
        || hook_scene_tree_method(runtime),
    )
}

/// Hooks `SceneTree.InvokeGodotClassMethod(in godot_string_name method,
/// NativeVariantPtrArgs args, out godot_variant ret)` to run [`tick`] before it.
#[cfg(target_arch = "x86_64")]
fn hook_scene_tree_method(runtime: &hao_runtime::Runtime) -> hao_runtime::Result<()> {
    use hao_runtime::{ClrObject, Original};
    use std::ffi::c_void;

    install_native_pump(SCENE_TREE_PUMP, || {
        runtime.hook_method(
            GodotType::SceneTree.module(),
            GodotType::SceneTree.full_name(),
            "InvokeGodotClassMethod",
            |this: ClrObject,
             method: *mut c_void,
             args: *mut c_void,
             ret: *mut c_void,
             original: Original<_, bool>| {
                tick();
                original.call((this, method, args, ret))
            },
        )?;
        tracing::info!("lifecycle: hooked SceneTree.InvokeGodotClassMethod");
        Ok(())
    })
}

/// [`ensure_scene_tree_pump`] with the method resolution and the native
/// hook installation passed in.
#[cfg(target_arch = "x86_64")]
fn ensure_scene_tree_pump_with(
    resolve_method: impl FnOnce() -> hao_runtime::Result<usize>,
    install_native_pump: impl FnOnce() -> hao_runtime::Result<()>,
) -> hao_runtime::Result<()> {
    if !SCENE_TREE_REQUESTED.load(Ordering::SeqCst) || SCENE_TREE_PATCHED.load(Ordering::SeqCst) {
        return Ok(());
    }
    let ptr = match resolve_method() {
        Ok(ptr) => ptr,
        Err(e) if cfg!(unix) => {
            tracing::info!(
                "lifecycle: SceneTree.InvokeGodotClassMethod not resolvable yet ({e}); \
                 the GodotSharp IL rewrite will install the pump when it loads"
            );
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    // Resolving can load GodotSharp, which runs the IL rewrite.
    if SCENE_TREE_PATCHED.load(Ordering::SeqCst) {
        return Ok(());
    }
    tracing::info!("lifecycle: resolved SceneTree.InvokeGodotClassMethod at {ptr:#x}");
    install_native_pump()
}

// ── Path B: IL rewrite (game-specific) ────────────────────────────────

/// Intercepts the game assembly's load and rewrites the given method to
/// call [`hao_godot_tick`] via P/Invoke at the start of every invocation.
///
/// Must be called **before** the assembly is loaded (i.e., during
/// [`on_clr_init`](crate::on_clr_init), before `host.attach()`).
///
/// # Arguments
///
/// * `assembly_basename` — file name of the assembly, e.g. `"sts2.dll"`
/// * `type_name` — full type name, e.g. `"Namespace.MainNode"`
/// * `method_name` — the method to patch, e.g. `"_Process"`
/// * `lib_name` — the native library exporting `hao_godot_tick`, e.g.
///   the `LD_PRELOAD` path
#[cfg(all(unix, target_arch = "x86_64"))]
pub fn intercept_process(
    assembly_basename: &str,
    type_name: &str,
    method_name: &str,
    lib_name: &str,
) {
    let ty = type_name.to_string();
    let method = method_name.to_string();
    let lib = lib_name.to_string();

    hao_runtime::rewrite::intercept_assembly(assembly_basename, move |bytes| {
        let result = hao_runtime::rewrite::patch_call(bytes, &ty, &method, &lib, "hao_godot_tick");
        if result.is_ok() {
            mark_pump_active();
        }
        result
    });

    tracing::info!(
        "lifecycle: will patch {type_name}::{method_name} in {assembly_basename} \
         to call hao_godot_tick"
    );
}

/// The native entry point called from the IL-rewritten managed method.
/// Exported so the P/Invoke can resolve it.
///
/// The game reaches this from inside its own managed method (e.g. `_Process`)
/// through the P/Invoke that [`patch_call`](hao_runtime::rewrite::patch_call)
/// splices in, so the runtime has switched the thread to preemptive GC mode,
/// as it does for a [`hook_method`] callback. The callbacks' binding calls
/// therefore enter managed code through the runtime's invoke helpers; the
/// [`PreemptiveScope`](hao_runtime::gc_mode::PreemptiveScope) says so even
/// when a raw detour further up the stack marked the thread cooperative.
///
/// [`hook_method`]: hao_runtime::Runtime::hook_method
#[no_mangle]
pub extern "C" fn hao_godot_tick() {
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::debug!("tick: hao_godot_tick called for the first time");
    }
    let _preemptive = hao_runtime::gc_mode::PreemptiveScope::enter();
    tick();
}

// ── Path C: raw JIT hook ──────────────────────────────────────────────

/// Hooks a JIT'd native function at `addr` and uses it as the per-frame
/// pump. The function must run on the game's main thread every frame.
///
/// The hook knows only an address, so it can't build what
/// [`Runtime::hook_method`](hao_runtime::Runtime::hook_method) does for a named
/// method: callbacks run in cooperative GC mode, in a frame the GC can't see
/// past. A callback that allocates managed objects, or waits for another
/// thread, can leave the game with stale references. The function may take up
/// to six integer or pointer arguments.
///
/// Prefer [`hook_scene_tree`] unless you need to hook a specific method.
/// Call after the CLR is attached and you have resolved a suitable method
/// via [`Runtime::method_pointer_from_loaded`](hao_runtime::Runtime::method_pointer_from_loaded).
///
/// Only one native pump is installed per process: calling this again with
/// the same `addr` does nothing, and with a different one is an error.
#[cfg(target_arch = "x86_64")]
pub fn start_pump(addr: usize) -> hao_runtime::Result<()> {
    install_native_pump(addr, || {
        let target = std::ptr::NonNull::new(addr as *mut std::ffi::c_void)
            .ok_or_else(|| hao_runtime::Error::Other("lifecycle hook on a null address".into()))?;
        let detour = std::ptr::NonNull::new(pump_detour as *const () as *mut std::ffi::c_void)
            .expect("a function's address is never null");
        let hook = unsafe { hooking::detour_raw(target, detour, Some(&PUMP_ORIGINAL)) }
            .map_err(|e| hao_runtime::Error::Other(format!("lifecycle hook failed: {e:?}")))?;
        // The hook stays active for the process lifetime.
        hook.leak();
        tracing::info!("lifecycle: pump hook installed at {addr:#x}");
        Ok(())
    })
}

/// Runs `install` unless a native pump is already installed: does nothing when
/// it is the one `pump` identifies, and fails when it is another.
#[cfg(target_arch = "x86_64")]
fn install_native_pump(
    pump: usize,
    install: impl FnOnce() -> hao_runtime::Result<()>,
) -> hao_runtime::Result<()> {
    if let Err(installed) =
        NATIVE_PUMP_ADDR.compare_exchange(0, pump, Ordering::SeqCst, Ordering::SeqCst)
    {
        if installed == pump {
            tracing::debug!("lifecycle: this pump hook is already installed");
            return Ok(());
        }
        return Err(hao_runtime::Error::Other(
            "lifecycle: a pump hook is already installed on another method".into(),
        ));
    }
    install().inspect_err(|_| NATIVE_PUMP_ADDR.store(0, Ordering::SeqCst))?;
    mark_pump_active();
    Ok(())
}

#[cfg(target_arch = "x86_64")]
type PumpTarget = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize) -> usize;

/// The hooked method's original code, set when the pump hook is installed.
#[cfg(target_arch = "x86_64")]
static PUMP_ORIGINAL: hooking::Original<PumpTarget> = hooking::Original::new();

/// Takes and passes on every integer argument register, whether or not the
/// hooked method uses it.
#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn pump_detour(
    this: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
) -> usize {
    // SAFETY: the detour only runs once the hook that sets it is applied.
    let original = unsafe { PUMP_ORIGINAL.get() };
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::debug!("tick: pump_detour called for the first time");
    }
    {
        // An inline hook on JIT-compiled code: still in cooperative mode.
        let _cooperative = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
        tick();
    }
    unsafe { original(this, a, b, c, d, e) }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    static TICKS: AtomicUsize = AtomicUsize::new(0);

    /// Stands in for a JIT'd per-frame method: long enough to hook.
    #[inline(never)]
    extern "C" fn fake_frame(a: usize, b: usize, c: usize, d: usize, e: usize) -> usize {
        let mut acc = std::hint::black_box(a);
        for value in [b, c, d, e] {
            acc = acc.wrapping_mul(31).rotate_left(7) ^ std::hint::black_box(value);
        }
        acc
    }

    // One test: the pump state is process-global.
    #[test]
    fn pump_ticks_once_per_frame_and_dispatches_on_the_main_thread() {
        on_process(|| {
            TICKS.fetch_add(1, Ordering::SeqCst);
        });

        // The IL rewrite installed the pump: no native hook is resolved or applied.
        SCENE_TREE_REQUESTED.store(true, Ordering::SeqCst);
        mark_scene_tree_patched();
        ensure_scene_tree_pump_with(
            || panic!("resolved the method although the IL rewrite installed the pump"),
            || panic!("installed a native hook although the IL rewrite installed the pump"),
        )
        .unwrap();
        hao_godot_tick();
        assert_eq!(TICKS.load(Ordering::SeqCst), 1);

        // A native pump installed twice still ticks once per invocation.
        let frame_addr = fake_frame as *const () as usize;
        start_pump(frame_addr).unwrap();
        start_pump(frame_addr).unwrap();
        assert!(start_pump(frame_addr + 1).is_err());
        let expected = {
            let mut acc = 1usize;
            for value in [2usize, 3, 4, 5] {
                acc = acc.wrapping_mul(31).rotate_left(7) ^ value;
            }
            acc
        };
        assert_eq!(fake_frame(1, 2, 3, 4, 5), expected);
        assert_eq!(TICKS.load(Ordering::SeqCst), 2);

        // The pump ran on this thread, so `call` runs inline instead of
        // waiting for a pump that this thread would have to perform.
        assert!(is_main_thread());
        assert_eq!(crate::dispatch::call(|| 7).unwrap(), 7);

        // A panicking job doesn't stop the jobs queued after it.
        let ran_after_panic = Arc::new(AtomicBool::new(false));
        crate::dispatch::queue(|| panic!("job panics")).unwrap();
        let flag = ran_after_panic.clone();
        crate::dispatch::queue(move || flag.store(true, Ordering::SeqCst)).unwrap();
        crate::dispatch::drain_pending();
        assert!(ran_after_panic.load(Ordering::SeqCst));
    }
}
