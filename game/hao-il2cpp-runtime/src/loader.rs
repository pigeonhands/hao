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
        atomic::{AtomicBool, AtomicU8, Ordering},
        Mutex, OnceLock,
    },
    thread::ThreadId,
    time::Duration,
};

use native::{Library, ModuleHandle};

use crate::{is_game_assembly, loaded_game_assembly, original, Error, Il2Cpp, Result};

type Callback = Box<dyn FnOnce(&'static Il2Cpp) -> Result<()> + Send>;

static CALLBACKS: Mutex<Vec<Callback>> = Mutex::new(Vec::new());
static LOADER_HOOKED: AtomicBool = AtomicBool::new(false);
static INIT_HOOKED: AtomicBool = AtomicBool::new(false);
/// Whether the game's call of `il2cpp_init` came through the hook.
static INIT_ENTERED: AtomicBool = AtomicBool::new(false);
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
/// (When it is loaded while the game is already inside `il2cpp_init`, the
/// callback runs on a thread of its own a little after the runtime is up.)
/// The callback always runs on a thread attached to the runtime.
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
        Ok(il2cpp) => attached(il2cpp, || run_with(callback, il2cpp)),
        Err(e) => tracing::error!("{}", e),
    }
}

/// Runs `work` with the calling thread attached to the runtime, and leaves
/// the thread as it was found: one that ends while attached stalls the
/// collector.
fn attached(il2cpp: &Il2Cpp, work: impl FnOnce()) {
    let was_attached = !unsafe { (il2cpp.api().il2cpp_thread_current)() }.is_null();
    if !was_attached {
        il2cpp.attach_thread();
    }
    work();
    if !was_attached {
        il2cpp.detach_thread();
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

/// Whether `il2cpp_init` is known to have returned.
fn init_has_returned() -> bool {
    INITIALIZED.load(Ordering::SeqCst) || INIT_THREAD.get().is_some()
}

/// Whether the runtime can be used: `il2cpp_init` has returned. While this
/// crate watches `il2cpp_init` only its return counts, since the core library
/// is set part-way through. Unwatched, the core library is all there is to go
/// by.
pub(crate) fn has_started(il2cpp: &Il2Cpp) -> bool {
    init_has_returned() || (!INIT_HOOKED.load(Ordering::SeqCst) && runtime_started(il2cpp))
}

/// [`has_started`], where `watched` is what [`watch_for_the_start`] said.
/// With no watch in place yet the core library doesn't count: the game may
/// be inside `il2cpp_init`.
pub(crate) fn has_started_for_sure(il2cpp: &Il2Cpp, watched: bool) -> bool {
    init_has_returned() || (watched && has_started(il2cpp))
}

/// [`WATCH`] before the first call of [`watch_for_the_start`].
const NOT_WATCHED: u8 = 0;
/// [`WATCH`] while that call is at work.
const WATCH_BEGINS: u8 = 1;
/// [`WATCH`] from then on.
const WATCHED: u8 = 2;
static WATCH: AtomicU8 = AtomicU8::new(NOT_WATCHED);

/// Has the start of the runtime watched for, on the first call. Gives
/// whether that is done, which it is not for a call made while the first is
/// at work: from another thread, or from an [`on_init`] callback the first
/// one runs. Neither can wait for it, as a callback would wait for itself.
pub(crate) fn watch_for_the_start() -> bool {
    match WATCH.compare_exchange(
        NOT_WATCHED,
        WATCH_BEGINS,
        Ordering::SeqCst,
        Ordering::SeqCst,
    ) {
        Ok(_) => {
            if !init_has_returned() {
                if let Err(e) = install() {
                    tracing::error!("could not watch for the game binary: {}", e);
                }
            }
            WATCH.store(WATCHED, Ordering::SeqCst);
            true
        }
        Err(state) => state == WATCHED,
    }
}

fn install() -> Result<()> {
    // Its return is watched for already. The runtime may be part-way through
    // the start, where its core library is there but it can't be used.
    if INIT_HOOKED.load(Ordering::SeqCst) {
        return Ok(());
    }
    // The binary may already be loaded, and may already be initialised.
    if let Some(path) = loaded_game_assembly() {
        crate::check_format(&path)?;
        if let Ok(library) = Library::loaded(&path) {
            tracing::debug!(path = %path.display(), "game binary already loaded");
            if let Ok(il2cpp) = Il2Cpp::loaded() {
                if runtime_started(il2cpp) {
                    // Injected after il2cpp_init: attach this thread and run now.
                    tracing::debug!("il2cpp already initialised; running callbacks immediately");
                    attached(il2cpp, run_callbacks);
                    return Ok(());
                }
                hook_init(&library)?;
                watch_for_a_missed_init(il2cpp);
                return Ok(());
            }
            return hook_init(&library);
        }
    }
    if LOADER_HOOKED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    hook_loader()
}

/// How often [`watch_for_a_missed_init`] looks.
const MISSED_INIT_POLL: Duration = Duration::from_millis(100);
/// How long the core library has to have been there, with no call through the
/// hook, before the call counts as missed. The rest of `il2cpp_init` runs in
/// this time.
const MISSED_INIT_GRACE: Duration = Duration::from_secs(3);

/// Sees to it that the callbacks run when the game was already inside
/// `il2cpp_init` as it was hooked, so that no call will come through the
/// hook. The binary being loaded and the runtime not started looks the same
/// just before the call as during it.
fn watch_for_a_missed_init(il2cpp: &'static Il2Cpp) {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let watcher = std::thread::Builder::new()
        .name("il2cpp-init-watch".into())
        .spawn(move || {
            let missed = init_was_missed(
                || INIT_ENTERED.load(Ordering::SeqCst),
                || runtime_started(il2cpp),
                || std::thread::sleep(MISSED_INIT_POLL),
            );
            if missed {
                tracing::warn!(
                    "il2cpp_init was called before it was hooked; running callbacks now"
                );
                attached(il2cpp, run_callbacks);
            }
        });
    if let Err(e) = watcher {
        tracing::error!("could not watch for a missed il2cpp_init: {}", e);
    }
}

/// Waits until the call has come through the hook (`false`), or until the
/// runtime's core library has been there for [`MISSED_INIT_GRACE`] without
/// it (`true`).
fn init_was_missed(
    entered: impl Fn() -> bool,
    core_library_is_set: impl Fn() -> bool,
    wait: impl Fn(),
) -> bool {
    let polls_of_grace = MISSED_INIT_GRACE.as_millis() / MISSED_INIT_POLL.as_millis();
    let mut polls_with_core_library = 0;
    while polls_with_core_library < polls_of_grace {
        if entered() {
            return false;
        }
        if core_library_is_set() {
            polls_with_core_library += 1;
        }
        wait();
    }
    !entered()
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
    let mut hook =
        unsafe { hooking::TrampolineHook::create(init, detour_address(init_detour as *const ())) }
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
pub(crate) fn detour_address(detour: *const ()) -> NonNull<c_void> {
    NonNull::new(detour.cast_mut().cast()).expect("a function's address is never null")
}

// `il2cpp_init(const char*)` is an ordinary cdecl export on both platforms, so
// the detour is shared.
extern "C" fn init_detour(domain_name: *const c_char) -> i32 {
    let init = original!(extern "C" fn(*const c_char) -> i32);
    INIT_ENTERED.store(true, Ordering::SeqCst);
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
        hooking::TrampolineHook::create_by_name(
            None,
            c"dlopen",
            detour_address(dlopen_detour as *const ()),
        )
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
        hooking::TrampolineHook::create_by_name(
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

    /// Held by each test that uses what this module keeps for the process:
    /// the queue and the flags.
    static PROCESS_STATE: Mutex<()> = Mutex::new(());

    fn process_state() -> std::sync::MutexGuard<'static, ()> {
        PROCESS_STATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn every_callback_is_queued_for_the_drain_or_handed_back() {
        let _state = process_state();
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
        INITIALIZED.store(false, Ordering::SeqCst);
    }

    #[test]
    fn a_failed_init_hook_can_be_tried_again() {
        let _state = process_state();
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
        let _state = process_state();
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
            assert_eq!(has_started_for_sure(&il2cpp, true), started);
            // The game may be inside `il2cpp_init`.
            assert!(!has_started_for_sure(&il2cpp, false));
        }
        INITIALIZED.store(true, Ordering::SeqCst);
        assert!(has_started_for_sure(&with_corlib(a_corlib), false));
        INITIALIZED.store(false, Ordering::SeqCst);
    }

    #[test]
    fn an_init_is_missed_when_the_runtime_is_up_and_no_call_came_through() {
        let polls = std::cell::Cell::new(0);
        let wait = || polls.set(polls.get() + 1);
        // Up from the tenth look, never entered: missed, after the grace.
        assert!(init_was_missed(|| false, || polls.get() >= 10, wait));
        assert_eq!(polls.get(), 40);
        // Entered while the core library is there already: not missed.
        polls.set(0);
        assert!(!init_was_missed(
            || polls.get() >= 20,
            || polls.get() >= 10,
            wait
        ));
        // The game takes its time before it starts the runtime.
        polls.set(0);
        assert!(!init_was_missed(|| polls.get() >= 5_000, || false, wait));
    }

    #[test]
    fn panic_message_reads_string_payloads() {
        let payload = std::panic::catch_unwind(|| panic!("boom {}", 1)).unwrap_err();
        assert_eq!(panic_message(&*payload), "boom 1");
        let payload = std::panic::catch_unwind(|| panic!("static")).unwrap_err();
        assert_eq!(panic_message(&*payload), "static");
    }
}
