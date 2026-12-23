//! The per-frame pump on the method Godot itself calls every frame.
//!
//! Godot's .NET module calls `Godot.Bridge.ScriptManagerBridge.FrameCallback`
//! of `GodotSharp` once a frame on the main thread, in every game: it runs the
//! tasks awaiting the next frame. The methods of `SceneTree` are no place for a
//! pump: the engine runs its own tree natively, and reaches the managed class
//! only for a game whose C# derives from it.

use std::{
    sync::{Condvar, Mutex, PoisonError},
    time::Duration,
};

#[cfg(target_arch = "x86_64")]
use std::{ffi::c_void, ptr::NonNull};

#[cfg(target_arch = "x86_64")]
use hao_runtime::{Error, Result, Runtime};

#[cfg(target_arch = "x86_64")]
const ASSEMBLY: &str = "GodotSharp";
#[cfg(target_arch = "x86_64")]
const TYPE: &str = "Godot.Bridge.ScriptManagerBridge";
#[cfg(target_arch = "x86_64")]
const METHOD: &str = "FrameCallback";

/// Whether a pump of any kind has run a frame, and what waits for that.
static FIRST_FRAME: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Wakes [`wait_for_first_frame`]. Called once, by the first frame.
pub(super) fn first_frame_ran() {
    let (has_run, changed) = &FIRST_FRAME;
    *has_run.lock().unwrap_or_else(PoisonError::into_inner) = true;
    changed.notify_all();
}

/// Waits until a pump, whichever way it was set up, has run its first frame,
/// for at most `timeout`. Returns whether one has: `false` means that nothing
/// calls the pump, or not yet.
///
/// From the first frame on the main thread is known, so
/// [`dispatch::call`](crate::dispatch::call) is no longer refused. Don't call
/// this on the game's main thread, which would be waiting for itself.
///
/// ```no_run
/// use std::time::Duration;
/// use hao_godot::{dispatch, lifecycle};
///
/// fn attached(runtime: &hao_godot::Runtime) -> hao_runtime::Result<()> {
///     lifecycle::ensure_frame_pump(runtime)?;
///     if lifecycle::wait_for_first_frame(Duration::from_secs(1)) {
///         dispatch::call(|| println!("on Godot's main thread"))?;
///     }
///     Ok(())
/// }
/// ```
pub fn wait_for_first_frame(timeout: Duration) -> bool {
    let (has_run, changed) = &FIRST_FRAME;
    let has_run = has_run.lock().unwrap_or_else(PoisonError::into_inner);
    let (has_run, _) = changed
        .wait_timeout_while(has_run, timeout, |has_run| !*has_run)
        .unwrap_or_else(PoisonError::into_inner);
    *has_run
}

/// Has Godot's per-frame callback into C# run the pump, in any Godot game with
/// C#: rewrites `ScriptManagerBridge.FrameCallback` in `GodotSharp.dll`, as the
/// runtime loads it, to call [`hao_godot_frame_tick`] first.
///
/// Call it before `GodotSharp` loads, from the library's constructor or from
/// [`on_clr_init`](crate::on_clr_init), and [`ensure_frame_pump`] once the
/// runtime is attached. That sets the pump up where the rewrite can't: in a
/// mod injected after `GodotSharp` was loaded, on platforms where assemblies
/// aren't intercepted (anything but x86-64 unix, where this does nothing), or
/// for an assembly that can't be rewritten.
///
/// `lib_name` is the native library exporting `hao_godot_frame_tick`: the
/// mod's own, usually the `LD_PRELOAD` path. A second call does nothing.
///
/// ```no_run
/// extern "C" fn load() {
///     hao_godot::lifecycle::hook_frame_callback("libmymod.so");
///     hao_godot::on_clr_init(|host| {
///         let runtime = host.attach_detected().unwrap();
///         hao_godot::lifecycle::ensure_frame_pump(&runtime).unwrap();
///     });
/// }
/// ```
pub fn hook_frame_callback(lib_name: &str) {
    #[cfg(all(unix, target_arch = "x86_64"))]
    rewrite::request(lib_name);
    #[cfg(not(all(unix, target_arch = "x86_64")))]
    tracing::debug!("lifecycle: assemblies aren't rewritten here; {lib_name} is not imported");
}

/// The native entry point the rewritten `FrameCallback` calls, and the one the
/// hook on its compiled code goes through. Exported so the import resolves.
///
/// The engine calls `FrameCallback` as a native function
/// (`[UnmanagedCallersOnly]`). A hook on it runs before the thread enters
/// managed code, and the import of the rewritten method is reached after the
/// runtime has switched the thread out of it again, so either way the
/// callbacks run in preemptive GC mode.
#[no_mangle]
pub extern "C" fn hao_godot_frame_tick() {
    let _preemptive = hao_runtime::gc_mode::PreemptiveScope::enter();
    super::tick(super::TickSource::FrameCallback);
}

/// The rewrite of `GodotSharp` as it loads.
#[cfg(all(unix, target_arch = "x86_64"))]
mod rewrite {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{ASSEMBLY, METHOD, TYPE};

    static REQUESTED: AtomicBool = AtomicBool::new(false);
    static DONE: AtomicBool = AtomicBool::new(false);

    /// Whether the assembly was rewritten.
    pub(super) fn is_done() -> bool {
        DONE.load(Ordering::SeqCst)
    }

    pub(super) fn request(lib_name: &str) {
        if REQUESTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let library = lib_name.to_owned();
        hao_runtime::rewrite::intercept_assembly(&format!("{ASSEMBLY}.dll"), move |bytes| {
            let rewritten = hao_runtime::rewrite::patch_call(
                bytes,
                TYPE,
                METHOD,
                &library,
                "hao_godot_frame_tick",
            );
            match &rewritten {
                Ok(_) => {
                    DONE.store(true, Ordering::SeqCst);
                    super::super::mark_pump_active();
                    tracing::info!("lifecycle: {TYPE}.{METHOD} was rewritten to run the pump");
                }
                Err(error) => {
                    tracing::warn!(
                        "lifecycle: {ASSEMBLY} could not be rewritten ({error}); \
                         hooking the compiled {METHOD} once it has loaded"
                    );
                    super::hook_once_loaded(|| crate::runtime().ok().cloned());
                }
            }
            rewritten
        });
        tracing::info!("lifecycle: {TYPE}.{METHOD} will be rewritten to run the pump");
    }
}

/// How an attempt to set the pump up on a running runtime went.
#[cfg(target_arch = "x86_64")]
enum Attempt {
    /// The pump is in place: rewritten into the assembly, or hooked.
    InPlace,
    /// The method isn't there, and what the lookup said.
    NotLoaded(Error),
}

/// Makes sure the pump on Godot's per-frame callback is in place, once the
/// runtime is attached.
///
/// Does nothing where [`hook_frame_callback`] had the assembly rewritten, or
/// where it is in place already. Otherwise hooks the compiled
/// `FrameCallback`, which works whether or not [`hook_frame_callback`] was
/// called. If `GodotSharp` isn't loaded yet this returns `Ok`, and a
/// background thread tries again for two minutes; it logs an error if the
/// method never turns up. [`wait_for_first_frame`] tells whether the pump
/// runs.
///
/// A rewritten assembly and a hook on the compiled method are never both set
/// up: an assembly is rewritten before it is loaded, and the method is hooked
/// only once it is loaded and was not.
///
/// # Errors
/// The compiled method could not be hooked, or [`start_pump`](super::start_pump)
/// has hooked another one.
#[cfg(target_arch = "x86_64")]
pub fn ensure_frame_pump(runtime: &Runtime) -> Result<()> {
    if let Attempt::NotLoaded(missing) = set_up_once_loaded(runtime)? {
        tracing::info!("lifecycle: waiting for {ASSEMBLY} to load for the pump ({missing})");
        let runtime = runtime.clone();
        hook_once_loaded(move || Some(runtime.clone()));
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn is_rewritten() -> bool {
    #[cfg(unix)]
    return rewrite::is_done();
    #[cfg(not(unix))]
    false
}

#[cfg(target_arch = "x86_64")]
fn set_up_once_loaded(runtime: &Runtime) -> Result<Attempt> {
    if is_rewritten() {
        return Ok(Attempt::InPlace);
    }
    let entry = match runtime.method_pointer_from_loaded(ASSEMBLY, TYPE, METHOD) {
        Ok(entry) => entry,
        Err(missing @ Error::NotFound(_)) => return Ok(Attempt::NotLoaded(missing)),
        Err(error) => return Err(error),
    };
    // It may have loaded, and been rewritten, since the first look.
    if is_rewritten() {
        return Ok(Attempt::InPlace);
    }
    super::install_native_pump(super::FRAME_CALLBACK_PUMP, || hook(entry))?;
    Ok(Attempt::InPlace)
}

/// The hooked method's own code.
#[cfg(target_arch = "x86_64")]
static ORIGINAL: hooking::Original<extern "C" fn()> = hooking::Original::new();

/// Hooks `FrameCallback`, whose native entry point is `entry`.
#[cfg(target_arch = "x86_64")]
fn hook(entry: *const c_void) -> Result<()> {
    let target = NonNull::new(entry.cast_mut())
        .ok_or_else(|| Error::Other(format!("{TYPE}.{METHOD} has no address")))?;
    let detour = NonNull::new(frame_detour as *const () as *mut c_void)
        .expect("a function's address is never null");
    // SAFETY: the address is the native entry of a static
    // `[UnmanagedCallersOnly] void FrameCallback()`, which is what the detour
    // and `ORIGINAL` are declared as.
    let hook = unsafe { hooking::detour_raw(target, detour, Some(&ORIGINAL)) }
        .map_err(|error| Error::Other(format!("hooking {TYPE}.{METHOD} failed: {error}")))?;
    // In place for as long as the game runs.
    hook.leak();
    tracing::info!("lifecycle: hooked {TYPE}.{METHOD} at {entry:p} for the pump");
    Ok(())
}

/// Runs in place of `FrameCallback`.
#[cfg(target_arch = "x86_64")]
extern "C" fn frame_detour() {
    hao_godot_frame_tick();
    // SAFETY: set before the hook that leads here is applied.
    (unsafe { ORIGINAL.get() })();
}

/// Starts a thread that hooks the compiled method as soon as `runtime` gives a
/// runtime with `GodotSharp` loaded, unless one is waiting already.
#[cfg(target_arch = "x86_64")]
fn hook_once_loaded(runtime: impl Fn() -> Option<Runtime> + Send + 'static) {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    const BETWEEN_ATTEMPTS: Duration = Duration::from_millis(100);
    const PATIENCE: Duration = Duration::from_secs(120);
    static WAITING: AtomicBool = AtomicBool::new(false);

    fn wait(runtime: impl Fn() -> Option<Runtime>) {
        let started = Instant::now();
        let mut missing = "no runtime was attached".to_owned();
        while started.elapsed() < PATIENCE {
            std::thread::sleep(BETWEEN_ATTEMPTS);
            let Some(runtime) = runtime() else { continue };
            match set_up_once_loaded(&runtime) {
                Ok(Attempt::InPlace) => return,
                Ok(Attempt::NotLoaded(error)) => missing = error.to_string(),
                Err(error) => {
                    tracing::error!("lifecycle: no per-frame pump: {error}");
                    return;
                }
            }
        }
        tracing::error!(
            "lifecycle: no per-frame pump: gave up after {} seconds: {missing}",
            PATIENCE.as_secs()
        );
    }

    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiter = std::thread::Builder::new()
        .name("godot frame pump".into())
        .spawn(move || {
            wait(runtime);
            WAITING.store(false, Ordering::SeqCst);
        });
    if let Err(error) = waiter {
        WAITING.store(false, Ordering::SeqCst);
        tracing::error!("lifecycle: no thread to wait for {ASSEMBLY}: {error}");
    }
}
