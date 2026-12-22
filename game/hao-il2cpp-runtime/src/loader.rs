//! Runs mod code once the game's Il2Cpp runtime has started.
//!
//! Unity loads the game binary (`GameAssembly.so` / `GameAssembly.dll`) and
//! then calls `il2cpp_init`. A mod loaded earlier — with `LD_PRELOAD` on Unix,
//! or a proxy/injected DLL on Windows — watches the OS loader (`dlopen` /
//! `LoadLibraryExW`) for the binary to arrive, then hooks its `il2cpp_init`.
//! The two platforms share everything but four primitives: getting a handle to
//! an already-loaded module, resolving a symbol in it, and which loader
//! function to intercept.

use std::{
    ffi::{c_char, c_void},
    path::Path,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

#[cfg(unix)]
use std::ffi::{c_int, CStr, CString};
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

use crate::{is_game_assembly, loaded_game_assembly, original, Error, Il2Cpp, Result};

type Callback = Box<dyn FnOnce(&'static Il2Cpp) -> Result<()> + Send>;

/// A loaded-module handle: a `dlopen` handle on Unix, an `HMODULE` on Windows —
/// both just `*mut c_void`.
type ModuleHandle = *mut c_void;

static CALLBACKS: Mutex<Vec<Callback>> = Mutex::new(Vec::new());
static LOADER_HOOKED: AtomicBool = AtomicBool::new(false);
static INIT_HOOKED: AtomicBool = AtomicBool::new(false);
static INITIALIZED: AtomicBool = AtomicBool::new(false);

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

/// Whether the game's Il2Cpp runtime has already started, for a mod injected late.
fn already_running() -> bool {
    matches!(Il2Cpp::loaded(), Ok(il2cpp) if !unsafe { (il2cpp.api().il2cpp_domain_get)() }.is_null())
}

fn install() -> Result<()> {
    // The binary may already be loaded, and may already be initialised.
    if let Some(path) = loaded_game_assembly() {
        crate::check_format(&path)?;
        if let Some(handle) = module_handle(&path)? {
            tracing::debug!(path = %path.display(), "game binary already loaded");
            if already_running() {
                // Injected after il2cpp_init: attach this thread and run now.
                tracing::debug!("il2cpp already initialised; running callbacks immediately");
                if let Ok(il2cpp) = Il2Cpp::loaded() {
                    il2cpp.attach_thread();
                }
                run_callbacks();
                return Ok(());
            }
            return hook_init(handle);
        }
    }
    if LOADER_HOOKED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    hook_loader()
}

fn hook_init(handle: ModuleHandle) -> Result<()> {
    if INIT_HOOKED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let init = resolve_init(handle)?;
    tracing::debug!("hooking il2cpp_init");
    let init = NonNull::new(init.cast::<c_void>())
        .ok_or_else(|| Error::NotFound("il2cpp_init in the game binary".into()))?;
    let mut hook = unsafe { hooking::Hook::create(init, detour_address(init_detour as *const ())) }
        .map_err(Error::Hook)?;
    unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
    hook.leak();
    Ok(())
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
        run_callbacks();
    }
    result
}

// --- Unix: dlopen / dlsym ---

#[cfg(unix)]
fn module_handle(path: &Path) -> Result<Option<ModuleHandle>> {
    let name = CString::new(path.to_string_lossy().into_owned())
        .map_err(|_| Error::Nul(path.display().to_string()))?;
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD) };
    Ok((!handle.is_null()).then_some(handle))
}

#[cfg(unix)]
fn resolve_init(handle: ModuleHandle) -> Result<*mut u8> {
    let init = unsafe { libc::dlsym(handle, c"il2cpp_init".as_ptr()) };
    if init.is_null() {
        return Err(Error::NotFound("il2cpp_init in the game binary".into()));
    }
    Ok(init as *mut u8)
}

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
    if !handle.is_null() && !filename.is_null() && !INIT_HOOKED.load(Ordering::SeqCst) {
        let name = unsafe { CStr::from_ptr(filename) }.to_string_lossy();
        if is_game_assembly(name.as_ref()) {
            tracing::debug!(%name, "the game binary was loaded");
            if let Err(e) = hook_init(handle) {
                tracing::error!("could not hook il2cpp_init: {}", e);
            }
        }
    }
    handle
}

// --- Windows: GetModuleHandleW / GetProcAddress / LoadLibraryExW ---

#[cfg(windows)]
fn module_handle(path: &Path) -> Result<Option<ModuleHandle>> {
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    let name: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe { GetModuleHandleW(name.as_ptr()) };
    Ok((!handle.is_null()).then_some(handle))
}

#[cfg(windows)]
fn resolve_init(handle: ModuleHandle) -> Result<*mut u8> {
    unsafe extern "system" {
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    let init = unsafe { GetProcAddress(handle, c"il2cpp_init".as_ptr().cast()) };
    if init.is_null() {
        return Err(Error::NotFound("il2cpp_init in the game binary".into()));
    }
    Ok(init as *mut u8)
}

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
    if !handle.is_null() && !filename.is_null() && !INIT_HOOKED.load(Ordering::SeqCst) {
        let mut len = 0;
        while unsafe { *filename.add(len) } != 0 {
            len += 1;
        }
        let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(filename, len) });
        if is_game_assembly(&name) {
            tracing::debug!(%name, "the game binary was loaded");
            if let Err(e) = hook_init(handle) {
                tracing::error!("could not hook il2cpp_init: {}", e);
            }
        }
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
    fn panic_message_reads_string_payloads() {
        let payload = std::panic::catch_unwind(|| panic!("boom {}", 1)).unwrap_err();
        assert_eq!(panic_message(&*payload), "boom 1");
        let payload = std::panic::catch_unwind(|| panic!("static")).unwrap_err();
        assert_eq!(panic_message(&*payload), "static");
    }
}
