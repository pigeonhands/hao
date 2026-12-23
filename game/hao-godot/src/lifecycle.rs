//! Per-frame lifecycle callbacks on Godot's main thread.
//!
//! Three ways to set the pump up, in order of preference:
//!
//! **Godot's frame callback** ([`hook_frame_callback`] and
//! [`ensure_frame_pump`]): the managed method Godot's .NET module calls once a
//! frame on the main thread, in any game with C#, menus included. It is
//! rewritten in GodotSharp as the runtime loads it, or its compiled code is
//! hooked where GodotSharp was loaded before the mod or can't be rewritten.
//! Call both: the first early, the second once the runtime is attached.
//!
//! **A method of the game** ([`intercept_process`]): splices a P/Invoke
//! into a game type's `_Process` before the assembly loads. Must be called
//! during [`on_clr_init`](crate::on_clr_init), before `host.attach()`. Runs
//! while that node is in the tree.
//!
//! **A compiled method** ([`start_pump`]): hooks an already-JIT'd native
//! function pointer. Use when you have a resolved method pointer that runs
//! on the game thread each frame.
//!
//! Once any of them is set up, [`on_process`] registers per-frame
//! callbacks, and [`crate::dispatch`] runs what was queued each frame.
//! [`wait_for_first_frame`] tells whether anything runs the pump.
//!
//! # More than one pump
//!
//! Set up a single one. Where Godot's frame callback is among several, it is
//! the one that counts: from its first run on the others are ignored, so
//! callbacks still run once per frame. Without it, callbacks run each time any
//! pumped method does. Only one compiled method is ever hooked
//! ([`ensure_frame_pump`] and [`start_pump`] give an error for a second), and
//! an assembly file is rewritten once, for whichever call named it first.
//!
//! # Panics in callbacks
//!
//! Callbacks and queued closures run inside `catch_unwind`: a Rust panic is
//! logged and the frame carries on.
//!
//! # Where callbacks run
//!
//! A rewritten method reaches the pump through a P/Invoke, and Godot's frame
//! callback is hooked at the native entry the engine calls, so with either the
//! thread is outside managed code, in preemptive GC mode: a
//! [`Binding`](hao_runtime::Binding) call made from a callback enters managed
//! code through the runtime's invoke helpers, which report a managed
//! exception as [`Error::Managed`](hao_runtime::Error::Managed), and the
//! collector is free to move objects between two calls. An object address a
//! call returned is therefore only good until the next call; keep objects in
//! an [`ObjectHandle`](hao_runtime::ObjectHandle) instead (see
//! [`engine`](crate::engine#objects-between-calls)).
//!
//! [`start_pump`] patches compiled code directly, so its callbacks run in
//! cooperative mode, in a frame the collector can't see past.

#[cfg(target_arch = "x86_64")]
use std::sync::atomic::AtomicUsize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use crate::dispatch::main_thread_queue;

mod frame_callback;

#[cfg(target_arch = "x86_64")]
pub use frame_callback::ensure_frame_pump;
pub use frame_callback::{hao_godot_frame_tick, hook_frame_callback, wait_for_first_frame};

type Callback = Arc<dyn Fn() + Send + Sync>;

/// The per-frame callbacks, replaced as a whole when one is added so a frame
/// takes them with one reference count.
static CALLBACKS: Mutex<Option<Arc<[Callback]>>> = Mutex::new(None);
static PUMP_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static HAS_TICKED: AtomicBool = AtomicBool::new(false);
/// Whether Godot's frame callback has run the pump, which it then does every
/// frame.
static FRAME_CALLBACK_RUNS: AtomicBool = AtomicBool::new(false);
/// Address hooked by [`start_pump`], [`FRAME_CALLBACK_PUMP`] for the hook on
/// Godot's frame callback, or 0 while no compiled method is hooked.
#[cfg(target_arch = "x86_64")]
static NATIVE_PUMP_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Claims [`NATIVE_PUMP_ADDR`] for the hook on Godot's frame callback. No
/// method is at this address.
#[cfg(target_arch = "x86_64")]
const FRAME_CALLBACK_PUMP: usize = 1;

/// What runs the pump.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TickSource {
    /// Godot's own frame callback, once a frame.
    FrameCallback,
    /// A method [`intercept_process`] or [`start_pump`] was given.
    ChosenMethod,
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
/// [`hook_frame_callback`] or [`intercept_process`] was applied, or a hook of
/// [`ensure_frame_pump`] or [`start_pump`] is in place. Whether the method it
/// is in runs is another matter: see [`wait_for_first_frame`].
pub fn is_pump_active() -> bool {
    PUMP_ACTIVE.load(Ordering::Relaxed)
}

/// Records that something calls [`tick`] every frame, so the dispatch queue
/// accepts work, and that dropped object handles can be left to it.
fn mark_pump_active() {
    PUMP_ACTIVE.store(true, Ordering::SeqCst);
    main_thread_queue().mark_pump_installed();
    // Handles of objects dropped on other threads are freed between frames.
    hao_runtime::free_handles_on(main_thread_queue());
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

fn tick(source: TickSource) {
    match source {
        TickSource::FrameCallback => FRAME_CALLBACK_RUNS.store(true, Ordering::Relaxed),
        TickSource::ChosenMethod => {
            if FRAME_CALLBACK_RUNS.load(Ordering::Relaxed) {
                return;
            }
        }
    }
    let queue = main_thread_queue();
    // Before the callbacks, so a `dispatch::call` one of them makes runs
    // inline.
    queue.set_main_thread();
    if !HAS_TICKED.swap(true, Ordering::Relaxed) {
        tracing::info!("lifecycle: the per-frame pump ran its first frame");
        frame_callback::first_frame_ran();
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

// ── a method of the game, rewritten ────────────────────────────────

/// Intercepts the game assembly's load and rewrites the given method to
/// call [`hao_godot_tick`] via P/Invoke at the start of every invocation.
///
/// Must be called **before** the assembly is loaded (i.e., during
/// [`on_clr_init`](crate::on_clr_init), before `host.attach()`).
///
/// Once Godot's frame callback runs the pump as well
/// ([`hook_frame_callback`]), this method no longer does; see the
/// [module docs](self#more-than-one-pump).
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
    let _preemptive = hao_runtime::gc_mode::PreemptiveScope::enter();
    tick(TickSource::ChosenMethod);
}

// ── a compiled method, hooked ──────────────────────────────────────────────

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
/// Prefer [`ensure_frame_pump`] unless you need to hook a specific method.
/// Call after the CLR is attached and you have resolved a suitable method
/// via [`Runtime::method_pointer_from_loaded`](hao_runtime::Runtime::method_pointer_from_loaded).
///
/// Only one compiled method is hooked per process: calling this again with
/// the same `addr` does nothing, and with a different one, or after
/// [`ensure_frame_pump`] hooked Godot's frame callback, is an error.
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
    {
        // An inline hook on JIT-compiled code: still in cooperative mode.
        let _cooperative = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
        tick(TickSource::ChosenMethod);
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

        // Once Godot's frame callback runs the pump, nothing else does.
        hao_godot_frame_tick();
        assert_eq!(TICKS.load(Ordering::SeqCst), 3);
        assert_eq!(fake_frame(1, 2, 3, 4, 5), expected);
        hao_godot_tick();
        assert_eq!(TICKS.load(Ordering::SeqCst), 3);

        // A panicking job doesn't stop the jobs queued after it.
        let ran_after_panic = Arc::new(AtomicBool::new(false));
        crate::dispatch::queue(|| panic!("job panics")).unwrap();
        let flag = ran_after_panic.clone();
        crate::dispatch::queue(move || flag.store(true, Ordering::SeqCst)).unwrap();
        crate::dispatch::drain_pending();
        assert!(ran_after_panic.load(Ordering::SeqCst));
    }
}
