//! Runs mod code once the game's Il2Cpp runtime has started.
//!
//! Unity loads the game binary (`GameAssembly.so` / `GameAssembly.dll`) and
//! then calls `il2cpp_init`. A mod loaded earlier — with `LD_PRELOAD` on Unix,
//! or a proxy/injected DLL on Windows — watches the OS loader (`dlopen` /
//! `LoadLibraryExW`) for the binary to arrive, then hooks its `il2cpp_init`.
//! The two platforms share everything but four primitives: getting a handle to
//! an already-loaded module, resolving a symbol in it, and which loader
//! function to intercept, both through `native::Library`.

#[cfg(unix)]
use std::ffi::{c_int, CStr};
use std::{
    ffi::{c_char, c_void},
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    thread::ThreadId,
};

use native::{Library, ModuleHandle};

use crate::{is_game_assembly, loaded_game_assembly, original, Error, Il2Cpp, Result};

type Callback = Box<dyn FnOnce(&'static Il2Cpp) -> Result<()> + Send>;

static CALLBACKS: Mutex<Vec<Callback>> = Mutex::new(Vec::new());
static LOADER_HOOKED: AtomicBool = AtomicBool::new(false);
static INIT_HOOKED: AtomicBool = AtomicBool::new(false);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static INIT_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// The thread that ran `il2cpp_init`, which in a game is Unity's main thread.
/// `None` until the runtime starts, and for good when this crate was loaded
/// into a game whose runtime had already started.
pub fn init_thread() -> Option<ThreadId> {
    INIT_THREAD.get().copied()
}

/// Records the calling thread as the one that ran `il2cpp_init`.
pub(crate) fn record_init_thread() {
    let _ = INIT_THREAD.set(std::thread::current().id());
}

/// Runs `callback` once `il2cpp_init` has finished, or straight away if it already has.
///
/// The mod has to be loaded before the game binary initialises Il2Cpp, which
/// `LD_PRELOAD` (Unix) or proxy/injection load order (Windows) guarantees.
/// Errors are logged, and so are panics: the callback usually runs inside the
/// `il2cpp_init` hook, where unwinding into the game would abort it. (A managed
/// exception raised through the callback is not a Rust panic and isn't caught.)
pub fn on_init(callback: impl FnOnce(&'static Il2Cpp) -> Result<()> + Send + 'static) {
    match queue_unless_initialized(Box::new(callback)) {
        None => {
            if let Err(e) = install() {
                tracing::error!("could not watch for the game binary: {}", e);
            }
        }
        Some(callback) => run(callback),
    }
}

/// Queues `callback` for [`run_callbacks`], or hands it back when the runtime
/// is already initialised. Checked under the lock `run_callbacks` drains the
/// queue with, so a callback is never queued after the drain and stranded.
fn queue_unless_initialized(callback: Callback) -> Option<Callback> {
    let mut callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
    if INITIALIZED.load(Ordering::SeqCst) {
        return Some(callback);
    }
    callbacks.push(callback);
    None
}

fn run(callback: Callback) {
    match Il2Cpp::loaded() {
        Ok(il2cpp) => run_with(callback, il2cpp),
        Err(e) => tracing::error!("{}", e),
    }
}

/// Runs one callback, logging its error or panic.
fn run_with(callback: Callback, il2cpp: &'static Il2Cpp) {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(il2cpp))) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!("mod failed: {}", e),
        Err(panic) => tracing::error!("mod panicked: {}", panic_message(&*panic)),
    }
}

/// The message of a panic payload, when it is a string.
pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("<non-string panic payload>")
}

/// Marks the runtime initialised and takes the queued callbacks, once; later
/// calls get nothing.
fn take_callbacks_once() -> Vec<Callback> {
    let mut callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
    if INITIALIZED.swap(true, Ordering::SeqCst) {
        return Vec::new();
    }
    crate::invalidate_failed_lookups();
    std::mem::take(&mut *callbacks)
}

/// Runs every queued callback, once. Used when `il2cpp_init` finishes, or
/// straight away when the mod is injected into an already-running game.
fn run_callbacks() {
    let callbacks = take_callbacks_once();
    if callbacks.is_empty() {
        return;
    }
    match Il2Cpp::loaded() {
        Ok(il2cpp) => {
            for callback in callbacks {
                run_with(callback, il2cpp);
            }
        }
        Err(e) => tracing::error!("{}", e),
    }
}

/// Whether `il2cpp`'s runtime has started, for a mod injected late.
///
/// The core library image is set by `il2cpp_init` and only read by
/// `il2cpp_get_corlib`. (`il2cpp_domain_get` is no test: before the runtime
/// starts it allocates the domain from a collector that isn't there yet.)
fn runtime_started(il2cpp: &Il2Cpp) -> bool {
    !unsafe { (il2cpp.api().il2cpp_get_corlib)() }.is_null()
}

/// Whether the runtime can be used: `il2cpp_init` has returned. While this
/// crate watches `il2cpp_init` only its return counts, since the core library
/// is set part-way through. Unwatched, the core library is all there is to go
/// by.
pub(crate) fn has_started(il2cpp: &Il2Cpp) -> bool {
    let init_returned = INITIALIZED.load(Ordering::SeqCst) || INIT_THREAD.get().is_some();
    init_returned || (!INIT_HOOKED.load(Ordering::SeqCst) && runtime_started(il2cpp))
}

fn install() -> Result<()> {
    // The binary may already be loaded, and may already be initialised.
    if let Some(path) = loaded_game_assembly() {
        crate::check_format(&path)?;
        if let Ok(library) = Library::loaded(&path) {
            tracing::debug!(path = %path.display(), "game binary already loaded");
            if let Ok(il2cpp) = Il2Cpp::loaded() {
                if runtime_started(il2cpp) {
                    // Injected after il2cpp_init: attach this thread and run now.
                    tracing::debug!("il2cpp already initialised; running callbacks immediately");
                    il2cpp.attach_thread();
                    run_callbacks();
                    return Ok(());
                }
            }
            return hook_init(&library);
        }
    }
    if LOADER_HOOKED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    hook_loader()
}

/// Hooks `il2cpp_init` in `library`, once. A failed attempt leaves it to be
/// tried again, e.g. when the loader reports the binary a second time.
fn hook_init(library: &Library) -> Result<()> {
    if INIT_HOOKED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let hooked = apply_init_hook(library);
    if hooked.is_err() {
        INIT_HOOKED.store(false, Ordering::SeqCst);
    }
    hooked
}

fn apply_init_hook(library: &Library) -> Result<()> {
    let init = library
        .get_ptr("il2cpp_init")
        .map_err(|_| Error::NotFound("il2cpp_init in the game binary".into()))?;
    tracing::debug!("hooking il2cpp_init");
    let mut hook = unsafe { hooking::Hook::create(init, detour_address(init_detour as *const ())) }
        .map_err(Error::Hook)?;
    unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
    hook.leak();
    Ok(())
}

/// Hooks `il2cpp_init` in the module the OS loader just returned `handle`
/// for, if it is the game binary.
fn game_binary_loaded(name: &str, handle: *mut c_void) {
    let Some(handle) = NonNull::new(handle) else {
        return;
    };
    if INIT_HOOKED.load(Ordering::SeqCst) || !is_game_assembly(name) {
        return;
    }
    tracing::debug!(%name, "the game binary was loaded");
    // SAFETY: the loader just returned the handle, and the game keeps its
    // binary loaded. Not owned, so the game's reference is left alone.
    let library = unsafe { Library::from_handle(ModuleHandle(handle), false) };
    if let Err(e) = hook_init(&library) {
        tracing::error!("could not hook il2cpp_init: {}", e);
    }
}

/// A detour function's address, as the hooking calls take it.
fn detour_address(detour: *const ()) -> NonNull<c_void> {
    NonNull::new(detour.cast_mut().cast()).expect("a function's address is never null")
}

// `il2cpp_init(const char*)` is an ordinary cdecl export on both platforms, so
// the detour is shared.
extern "C" fn init_detour(domain_name: *const c_char) -> i32 {
    let init = original!(extern "C" fn(*const c_char) -> i32);
    tracing::debug!("il2cpp_init called");
    let result = init(domain_name);
    tracing::debug!(result, "il2cpp_init returned");
    if result != 0 {
        record_init_thread();
        run_callbacks();
    }
    result
}

// --- Unix: dlopen ---

#[cfg(unix)]
fn hook_loader() -> Result<()> {
    tracing::debug!("hooking dlopen to wait for the game binary");
    let mut hook = unsafe {
        hooking::Hook::create_by_name(None, c"dlopen", detour_address(dlopen_detour as *const ()))
    }
    .map_err(Error::Hook)?;
    unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
    hook.leak();
    Ok(())
}

#[cfg(unix)]
extern "C" fn dlopen_detour(filename: *const c_char, flags: c_int) -> *mut c_void {
    let dlopen = original!(extern "C" fn(*const c_char, c_int) -> *mut c_void);
    let handle = dlopen(filename, flags);
    if !filename.is_null() {
        let name = unsafe { CStr::from_ptr(filename) }.to_string_lossy();
        game_binary_loaded(&name, handle);
    }
    handle
}

// --- Windows: LoadLibraryExW ---

#[cfg(windows)]
fn hook_loader() -> Result<()> {
    tracing::debug!("hooking LoadLibraryExW to wait for the game binary");
    let mut hook = unsafe {
        hooking::Hook::create_by_name(
            Some(c"kernelbase.dll"),
            c"LoadLibraryExW",
            detour_address(loadlibrary_detour as *const ()),
        )
    }
    .map_err(Error::Hook)?;
    unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
    hook.leak();
    Ok(())
}

#[cfg(windows)]
extern "system" fn loadlibrary_detour(
    filename: *const u16,
    file: *mut c_void,
    flags: u32,
) -> *mut c_void {
    let load = original!(extern "system" fn(*const u16, *mut c_void, u32) -> *mut c_void);
    let handle = load(filename, file, flags);
    if !filename.is_null() {
        let mut len = 0;
        while unsafe { *filename.add(len) } != 0 {
            len += 1;
        }
        let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(filename, len) });
        game_binary_loaded(&name, handle);
    }
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, Arc, Barrier};

    // One test: the queue and the initialised flag are process-global.
    #[test]
    fn every_callback_is_queued_for_the_drain_or_handed_back() {
        const THREADS: usize = 8;
        const PER_THREAD: usize = 200;
        let handed_back = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(THREADS + 1));
        let queuers: Vec<_> = (0..THREADS)
            .map(|_| {
                let handed_back = handed_back.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..PER_THREAD {
                        if queue_unless_initialized(Box::new(|_| Ok(()))).is_some() {
                            handed_back.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        barrier.wait();
        let drained = take_callbacks_once().len();
        for queuer in queuers {
            queuer.join().unwrap();
        }
        let stranded = CALLBACKS.lock().unwrap().len();
        assert_eq!(stranded, 0, "callbacks queued after the drain");
        assert_eq!(
            drained + handed_back.load(Ordering::SeqCst),
            THREADS * PER_THREAD
        );
        assert!(take_callbacks_once().is_empty());
    }

    #[test]
    fn a_failed_init_hook_can_be_tried_again() {
        // This process has no `il2cpp_init` to hook.
        let library = Library::current().unwrap();
        assert!(matches!(hook_init(&library), Err(Error::NotFound(_))));
        assert!(!INIT_HOOKED.load(Ordering::SeqCst));
        assert!(matches!(hook_init(&library), Err(Error::NotFound(_))));
    }

    unsafe extern "C" fn no_corlib() -> crate::Ptr {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn a_corlib() -> crate::Ptr {
        NonNull::dangling().as_ptr()
    }

    /// `il2cpp_domain_get` aborts here, as every function not replaced does.
    #[test]
    fn the_runtime_has_started_once_the_core_library_is_set() {
        let with_corlib = |corlib: unsafe extern "C" fn() -> crate::Ptr| {
            let mut api = crate::Api::aborting_for_tests();
            api.il2cpp_get_corlib = corlib;
            Il2Cpp::new(api, Library::current().unwrap())
        };
        for (corlib, started) in [
            (no_corlib as unsafe extern "C" fn() -> _, false),
            (a_corlib, true),
        ] {
            let il2cpp = with_corlib(corlib);
            assert_eq!(runtime_started(&il2cpp), started);
            assert_eq!(il2cpp.has_started(), started);
        }
    }

    #[test]
    fn panic_message_reads_string_payloads() {
        let payload = std::panic::catch_unwind(|| panic!("boom {}", 1)).unwrap_err();
        assert_eq!(panic_message(&*payload), "boom 1");
        let payload = std::panic::catch_unwind(|| panic!("static")).unwrap_err();
        assert_eq!(panic_message(&*payload), "static");
    }
}
