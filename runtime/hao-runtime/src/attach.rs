//! Attach to a CoreCLR game's already-running runtime from a native mod loaded
//! before the runtime starts (via `LD_PRELOAD` on Linux, or an injected DLL on
//! Windows).
//!
//! CoreCLR has no public "attach to the running runtime" C API:
//! `coreclr_create_delegate` needs the host handle and domain id the game's host
//! created, and the runtime initialises only once per process. So we capture
//! them as the game creates them — inline-hooking the loader to see `coreclr`
//! arrive (it is loaded late and resolved dynamically, so symbol interposition
//! misses it), then inline-hooking `coreclr_initialize` to read its output.
//!
//! The loader differs per platform (`dlopen` / `LoadLibraryExW`); everything
//! else, including the `coreclr_initialize` hook, is shared. Requires x86_64,
//! where the inline-hook trampoline works. With the captured [`ClrHost`],
//! [`ClrHost::attach`] builds a [`Runtime`] bound to that CLR.
//!
//! ```no_run
//! // In the mod's entry point, which runs before the game starts .NET.
//! hao_runtime::attach::on_clr_init(|host| {
//!     // This runs on a background thread, so call only thread-agnostic
//!     // methods here.
//!     let runtime = host.attach_detected().expect("attach to the game's CoreCLR");
//!     let main = runtime.method_pointer("MyMod", "MyMod.Entry", "Run");
//!     # let _ = main;
//! });
//! ```

use std::{
    ffi::{c_char, c_int, c_void},
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};

use crate::{
    error::{cstring, Error},
    Result, Runtime,
};

/// `coreclr_initialize(exePath, friendlyName, propCount, keys, values, &hostHandle, &domainId)`.
type CoreclrInitialize = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *const *const c_char,
    *const *const c_char,
    *mut *mut c_void,
    *mut u32,
) -> c_int;

/// `coreclr_create_delegate(hostHandle, domainId, assembly, type, method, &delegate)`.
type CoreclrCreateDelegate = unsafe extern "C" fn(
    *mut c_void,
    u32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut *mut c_void,
) -> c_int;

/// The CoreCLR shared library's file name on this platform.
const CORECLR: &str = if cfg!(windows) {
    "coreclr.dll"
} else {
    "libcoreclr.so"
};

/// A handle to the game's running CoreCLR, captured from `coreclr_initialize`.
#[derive(Clone, Copy)]
pub struct ClrHost {
    /// The host handle `coreclr_initialize` returned, which
    /// `coreclr_create_delegate` needs.
    pub handle: *mut c_void,
    /// The id of the app domain the game's host created.
    pub domain: u32,
    create_delegate: CoreclrCreateDelegate,
}

// The handle and domain are used across threads; the delegate is thread safe.
unsafe impl Send for ClrHost {}
unsafe impl Sync for ClrHost {}

impl ClrHost {
    /// A native-callable pointer to a static `[UnmanagedCallersOnly]` method
    /// `type_name::method` in `assembly` (CoreCLR only exposes such methods
    /// directly; arbitrary methods need a managed loader on top of this).
    ///
    /// # Errors
    /// [`Error::Host`] with the `HRESULT` when the runtime refuses, e.g. for a
    /// method that isn't found or isn't `[UnmanagedCallersOnly]`.
    pub fn create_delegate(&self, assembly: &str, type_name: &str, method: &str) -> Result<usize> {
        let assembly = cstring(assembly)?;
        let type_name = cstring(type_name)?;
        let method = cstring(method)?;
        let mut delegate = std::ptr::null_mut();
        let code = unsafe {
            (self.create_delegate)(
                self.handle,
                self.domain,
                assembly.as_ptr(),
                type_name.as_ptr(),
                method.as_ptr(),
                &mut delegate,
            )
        };
        if code != 0 {
            return Err(Error::Host {
                function: "coreclr_create_delegate",
                code: code as u32,
            });
        }
        Ok(delegate as usize)
    }

    /// Attaches hao's runtime to the game's CoreCLR, so any managed method can be
    /// called (via [`Runtime::method_pointer`]), reading the .NET version off
    /// the runtime that is loaded: the version of the `System.Private.CoreLib`
    /// next to it.
    ///
    /// # Errors
    /// When that assembly isn't a file beside the runtime library (a
    /// single-file app, which carries it inside the executable) or can't be
    /// read; say the version with [`attach`](Self::attach) then. Otherwise as
    /// [`attach`](Self::attach).
    ///
    /// ```no_run
    /// hao_runtime::attach::on_clr_init(|host| {
    ///     let runtime = host.attach_detected().expect("attach to the game's CoreCLR");
    ///     # let _ = runtime;
    /// });
    /// ```
    pub fn attach_detected(&self) -> Result<Runtime> {
        self.attach(loaded_dotnet_major()?)
    }

    /// Attaches hao's runtime to the game's CoreCLR, so any managed method can be
    /// called (via [`Runtime::method_pointer`]). `major` is the game's .NET major
    /// version (e.g. 9 for a .NET 9 game); [`attach_detected`](Self::attach_detected)
    /// finds it out instead.
    pub fn attach(&self, major: u16) -> Result<Runtime> {
        Runtime::coreclr_attach(
            self.handle,
            self.domain,
            self.create_delegate as *const c_void,
            major,
        )
    }
}

/// The .NET major version of the CoreCLR loaded in this process: the assembly
/// version of the `System.Private.CoreLib.dll` beside the runtime library.
fn loaded_dotnet_major() -> Result<u16> {
    let coreclr = loaded_coreclr().ok_or_else(|| Error::NotFound(format!("a loaded {CORECLR}")))?;
    let path = coreclr
        .info()
        .map_err(|e| Error::Library(CORECLR.into(), e))?
        .path;
    core_library_major(&path.with_file_name("System.Private.CoreLib.dll"))
}

/// The major version of the assembly at `core_library`.
fn core_library_major(core_library: &std::path::Path) -> Result<u16> {
    let unreadable = |reason: String| {
        Error::Other(format!(
            "can't tell the .NET version from {}: {reason}",
            core_library.display()
        ))
    };
    let module =
        hao::Module::from_path_no_resolve(core_library).map_err(|e| unreadable(e.to_string()))?;
    let assembly = module
        .assembly
        .as_ref()
        .ok_or_else(|| unreadable("it has no assembly manifest".into()))?;
    let major = assembly.get().version.major;
    Ok(major)
}

/// The captured host and the callbacks waiting for it, under one lock so a
/// registration can never slip between "not captured yet" and the drain.
static HOST_SLOT: HostSlot<ClrHost> = HostSlot::new();
/// The game's CoreCLR, opened once it is loaded. Holding it here keeps the
/// library (and the function pointers taken from it) alive: the runtime is
/// never unloaded, so it is never closed.
static CORECLR_LIBRARY: OnceLock<native::Library> = OnceLock::new();
static CREATE_DELEGATE: AtomicUsize = AtomicUsize::new(0);
static LOADER_HOOKED: AtomicBool = AtomicBool::new(false);
static INIT_HOOKED: AtomicBool = AtomicBool::new(false);

/// Installs the loader hook (`dlopen` / `LoadLibraryExW`) so that the
/// runtime's library load is detected as early as possible.
///
/// Safe to call more than once — subsequent calls are no-ops. Call it from
/// `.init_array` / `ctor()` when the mod needs the CLR but registers the
/// [`on_clr_init`] callback later (e.g. from a separate thread).
pub fn ensure_loader_hook() {
    install_loader_hook();
}

/// Runs `callback` once the game's CoreCLR host has been captured. Call it from
/// a mod's entry point (which the loader runs before the game starts the
/// runtime).
///
/// The callback runs on a background thread, **not** the game's init thread:
/// running managed code during `coreclr_initialize` corrupts the runtime's
/// bootstrap and crashes the game. It is therefore also not on any engine main
/// thread, so it may call thread-agnostic (corlib) methods but must not touch a
/// main-thread-only API until it has a main-thread callback to run on.
pub fn on_clr_init(callback: impl FnOnce(ClrHost) + Send + 'static) {
    // Attach-time injection: the stub may load *after* the game already ran
    // coreclr_initialize, so hooking it would never fire. If the CLR is already
    // up, capture its host directly from the exported GetCLRRuntimeHost (the
    // runtime is fully started, so managed code is safe).
    if !HOST_SLOT.is_published() {
        if let Some(host) = try_capture_running_host() {
            tracing::debug!("on_clr_init: captured the running CLR via GetCLRRuntimeHost");
            HOST_SLOT.publish(host);
        }
    }
    match HOST_SLOT.register(Box::new(callback)) {
        Registration::RanNow => tracing::debug!("on_clr_init: host already captured"),
        Registration::Pending => {
            tracing::debug!("on_clr_init: CLR not started, waiting for coreclr_initialize");
            install_loader_hook();
        }
    }
}

/// What [`HostSlot::register`] did with a callback.
#[derive(Debug, PartialEq, Eq)]
enum Registration {
    /// The host was already published; the callback was started on its own thread.
    RanNow,
    /// The callback is queued until [`HostSlot::publish`].
    Pending,
}

struct SlotState<Host> {
    host: Option<Host>,
    pending: Vec<Box<dyn FnOnce(Host) + Send>>,
}

/// A host published once, and the callbacks waiting for it. Registering and
/// publishing take the same lock, so a callback registered concurrently with
/// the publish either sees the host or is drained by the publish — never lost.
struct HostSlot<Host> {
    state: Mutex<SlotState<Host>>,
}

impl<Host: Copy + Send + 'static> HostSlot<Host> {
    const fn new() -> Self {
        Self {
            state: Mutex::new(SlotState {
                host: None,
                pending: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState<Host>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_published(&self) -> bool {
        self.lock().host.is_some()
    }

    /// Runs `callback` with the host on a background thread, now if the host
    /// is published, else once it is.
    fn register(&self, callback: Box<dyn FnOnce(Host) + Send>) -> Registration {
        let mut state = self.lock();
        match state.host {
            Some(host) => {
                drop(state);
                run_callbacks(host, vec![callback]);
                Registration::RanNow
            }
            None => {
                state.pending.push(callback);
                Registration::Pending
            }
        }
    }

    /// Publishes `host` (the first publish wins) and starts the queued
    /// callbacks on a background thread, off the caller's thread.
    fn publish(&self, host: Host) {
        let pending = {
            let mut state = self.lock();
            if state.host.is_some() {
                return;
            }
            state.host = Some(host);
            std::mem::take(&mut state.pending)
        };
        if !pending.is_empty() {
            run_callbacks(host, pending);
        }
    }
}

/// Runs `callbacks` in order on one background thread. A panicking callback is
/// logged and the rest still run.
fn run_callbacks<Host: Copy + Send + 'static>(
    host: Host,
    callbacks: Vec<Box<dyn FnOnce(Host) + Send>>,
) {
    std::thread::spawn(move || {
        for callback in callbacks {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(host))).is_err() {
                tracing::error!("an on_clr_init callback panicked");
            }
        }
    });
}

/// Runs `body`, logging instead of unwinding if it panics: for detour code,
/// where a panic would unwind into the game's C caller.
fn without_unwinding(context: &str, body: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_err() {
        tracing::error!("hao-runtime: {context} panicked; continuing");
    }
}

/// If CoreCLR is already loaded *and initialized* (attach-time injection, after
/// `coreclr_initialize` has run), capture the running host without hooking init.
///
/// hao runs inside the target process, so it can call the exported
/// `GetCLRRuntimeHost` directly: it returns the live `CorHost2` (the same object
/// `coreclr_create_delegate` expects), accepting `IID_IUnknown`. The default
/// AppDomain id is 1. Returns `None` if CoreCLR isn't loaded or isn't started
/// yet, in which case the caller falls back to hooking `coreclr_initialize`.
///
/// `GetCLRRuntimeHost` hands out a host object whether or not the runtime has
/// started, so a loaded-but-uninitialised CoreCLR is told apart first (see
/// [`runtime_started`]). On Windows that check is not available, so a host is
/// captured as soon as `coreclr.dll` is loaded: inject only after startup there.
fn try_capture_running_host() -> Option<ClrHost> {
    // IID_IUnknown {00000000-0000-0000-C000-000000000046}.
    const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
    type GetClrRuntimeHost = unsafe extern "C" fn(*const u8, *mut *mut c_void) -> c_int;

    let lib = loaded_coreclr()?;
    if !runtime_started() {
        tracing::debug!("{CORECLR} is loaded but the runtime has not started");
        return None;
    }
    let get_host = unsafe { lib.get::<GetClrRuntimeHost>(c"GetCLRRuntimeHost") }.ok()?;
    let create = unsafe { lib.get::<CoreclrCreateDelegate>(c"coreclr_create_delegate") }.ok()?;
    let create_delegate: CoreclrCreateDelegate = *create;

    let mut host: *mut c_void = std::ptr::null_mut();
    let code = unsafe { (*get_host)(IID_IUNKNOWN.as_ptr(), &mut host) };

    if code != 0 || host.is_null() {
        return None; // not initialized yet → hook coreclr_initialize instead
    }
    Some(ClrHost {
        handle: host,
        domain: 1,
        create_delegate,
    })
}

/// Whether the loaded CoreCLR has started: its startup maps
/// `System.Private.CoreLib.dll`, which nothing does before `coreclr_initialize`.
#[cfg(target_os = "linux")]
fn runtime_started() -> bool {
    std::fs::read_to_string("/proc/self/maps")
        .is_ok_and(|maps| maps.contains("System.Private.CoreLib.dll"))
}

/// No started check off Linux; see [`try_capture_running_host`].
#[cfg(not(target_os = "linux"))]
fn runtime_started() -> bool {
    true
}

/// The game's CoreCLR if it is already loaded, kept open for the life of the
/// process. Never loads it: opening `libcoreclr.so` / `coreclr.dll` by name
/// could otherwise load a different (system) copy before the game loads its own.
fn loaded_coreclr() -> Option<&'static native::Library> {
    if let Some(lib) = CORECLR_LIBRARY.get() {
        return Some(lib);
    }
    // Opened outside `get_or_init`: on Unix the open goes through the `dlopen`
    // hook, which may re-enter here. If both set it, the spare handle is closed
    // and the library stays loaded through the other.
    let lib = match native::Library::loaded(CORECLR) {
        Ok(lib) => lib,
        Err(e) => {
            tracing::debug!("{CORECLR} is not loaded yet: {e}");
            return None;
        }
    };
    let _ = CORECLR_LIBRARY.set(lib);
    CORECLR_LIBRARY.get()
}

fn hook_coreclr_init() {
    once_until_it_succeeds(&INIT_HOOKED, || {
        let lib = loaded_coreclr().ok_or_else(|| format!("{CORECLR} is not loaded"))?;
        let init = unsafe { lib.get::<CoreclrInitialize>(c"coreclr_initialize") };
        let create = unsafe { lib.get::<CoreclrCreateDelegate>(c"coreclr_create_delegate") };
        let (Ok(init), Ok(create)) = (init, create) else {
            return Err(format!(
                "coreclr_initialize or coreclr_create_delegate not found in {CORECLR}"
            ));
        };
        let init_addr = NonNull::new((*init) as usize as *mut c_void)
            .ok_or("coreclr_initialize resolved to a null address")?;
        CREATE_DELEGATE.store((*create) as usize, Ordering::SeqCst);

        tracing::info!("hooking coreclr_initialize");
        unsafe {
            hooking::detour_raw(
                init_addr,
                detour_address(coreclr_init_detour as *const ()),
                Some(&CORECLR_INITIALIZE),
            )
        }
        .map_err(|e| format!("{e:?}"))?
        .leak();
        Ok(())
    });
}

/// Runs `attempt` unless `done` says an earlier attempt succeeded or one is
/// under way, and leaves `done` set only if it succeeds: a failed attempt can
/// be made again, e.g. when a later library load turns out to be the runtime.
fn once_until_it_succeeds(
    done: &AtomicBool,
    attempt: impl FnOnce() -> std::result::Result<(), String>,
) {
    if done.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(error) = attempt() {
        tracing::error!("not hooking coreclr_initialize: {error}");
        done.store(false, Ordering::SeqCst);
    }
}

/// A detour function's address, as the hooking calls take it.
fn detour_address(detour: *const ()) -> NonNull<c_void> {
    NonNull::new(detour.cast_mut().cast()).expect("a function's address is never null")
}

/// The original `coreclr_initialize`, set when it is hooked.
static CORECLR_INITIALIZE: hooking::Original<CoreclrInitialize> = hooking::Original::new();

extern "C" fn coreclr_init_detour(
    exe: *const c_char,
    name: *const c_char,
    count: c_int,
    keys: *const *const c_char,
    values: *const *const c_char,
    host_handle: *mut *mut c_void,
    domain_id: *mut u32,
) -> c_int {
    // SAFETY: the detour only runs once the hook that sets it is applied.
    let original = unsafe { CORECLR_INITIALIZE.get() };

    // Arm assembly interception BEFORE the original coreclr_initialize runs.
    // The CLR opens assemblies (including GodotSharp.dll) during init, so
    // the open/openat hooks must be in place before the first assembly load.
    // The redirect() function only intercepts registered target basenames —
    // all other file opens pass through, so this is safe.
    tracing::debug!("coreclr_initialize called, arming assembly interception");
    #[cfg(all(unix, target_arch = "x86_64"))]
    without_unwinding(
        "arming assembly interception",
        crate::rewrite::arm_interception,
    );

    let result = unsafe { original(exe, name, count, keys, values, host_handle, domain_id) };
    without_unwinding("capturing the CLR host", || {
        capture_initialized_host(result, host_handle, domain_id)
    });
    result
}

/// Publishes the host `coreclr_initialize` just returned, if it succeeded.
fn capture_initialized_host(result: c_int, host_handle: *mut *mut c_void, domain_id: *mut u32) {
    tracing::info!("coreclr_initialize returned 0x{result:x}");
    if result != 0 || host_handle.is_null() || domain_id.is_null() {
        return;
    }
    let create = CREATE_DELEGATE.load(Ordering::SeqCst);
    if create == 0 {
        return;
    }
    let handle = unsafe { *host_handle };
    let domain = unsafe { *domain_id };
    let host = ClrHost {
        handle,
        domain,
        create_delegate: unsafe { std::mem::transmute::<usize, CoreclrCreateDelegate>(create) },
    };
    tracing::info!("captured CLR host: handle={handle:?}, domain={domain}");
    HOST_SLOT.publish(host);
}

// --- loader hook (the only platform-specific part) -----------------------

#[cfg(unix)]
fn install_loader_hook() {
    if LOADER_HOOKED.swap(true, Ordering::SeqCst) {
        return;
    }
    // The game's init may have loaded CoreCLR before this ran; if so, hook it
    // directly. (Not `dlsym(RTLD_DEFAULT, ..)`: the host loads CoreCLR
    // `RTLD_LOCAL`, so its symbols aren't in the global scope.)
    if loaded_coreclr().is_some() {
        tracing::info!("{CORECLR} is already loaded, hooking coreclr_initialize directly");
        hook_coreclr_init();
        return;
    }

    tracing::info!("hooking dlopen to wait for {CORECLR}");
    match unsafe {
        hooking::detour_raw_by_name(
            None,
            c"dlopen",
            detour_address(dlopen_detour as *const ()),
            Some(&DLOPEN),
        )
    } {
        Ok(hook) => hook.leak(),
        Err(e) => tracing::error!("hooking dlopen failed: {e:?}"),
    }
}

#[cfg(unix)]
type Dlopen = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;

/// The original `dlopen`, set when it is hooked.
#[cfg(unix)]
static DLOPEN: hooking::Original<Dlopen> = hooking::Original::new();

#[cfg(unix)]
extern "C" fn dlopen_detour(filename: *const c_char, flags: c_int) -> *mut c_void {
    // SAFETY: the detour only runs once the hook that sets it is applied.
    let original = unsafe { DLOPEN.get() };
    let handle = unsafe { original(filename, flags) };
    without_unwinding("the dlopen hook", || watch_for_coreclr(filename, handle));
    handle
}

/// After a `dlopen`, hooks `coreclr_initialize` if the library just loaded is
/// CoreCLR (by name, or because it exports `coreclr_initialize`).
#[cfg(unix)]
fn watch_for_coreclr(filename: *const c_char, handle: *mut c_void) {
    if !handle.is_null() && !INIT_HOOKED.load(Ordering::SeqCst) {
        if !filename.is_null() {
            let name = unsafe { std::ffi::CStr::from_ptr(filename) }.to_string_lossy();
            if name.contains(CORECLR) {
                tracing::info!("{CORECLR} loaded: {name}");
                hook_coreclr_init();
            }
        }
        // CoreCLR may arrive through a chain (hostfxr → hostpolicy →
        // coreclr) where intermediate loads don't mention "coreclr" in
        // the filename.  Probe the specific handle for coreclr_initialize.
        if !INIT_HOOKED.load(Ordering::SeqCst) && exports_coreclr_initialize(handle) {
            hook_coreclr_init();
        }
    }
}

/// Whether the library behind the loader's `handle` exports
/// `coreclr_initialize`.
fn exports_coreclr_initialize(handle: *mut c_void) -> bool {
    let Some(handle) = NonNull::new(handle) else {
        return false;
    };
    // SAFETY: the loader just returned the handle; it is only borrowed here.
    let library = unsafe { native::Library::from_handle(native::ModuleHandle(handle), false) };
    library.get_ptr(c"coreclr_initialize").is_ok()
}

#[cfg(windows)]
fn install_loader_hook() {
    if LOADER_HOOKED.swap(true, Ordering::SeqCst) {
        return;
    }
    // The game's init may have loaded CoreCLR before this ran; if so, hook it
    // directly, as LoadLibraryExW won't be called for it again.
    if loaded_coreclr().is_some() {
        tracing::info!("{CORECLR} is already loaded, hooking coreclr_initialize directly");
        hook_coreclr_init();
        return;
    }

    tracing::info!("hooking LoadLibraryExW to wait for {CORECLR}");
    match unsafe {
        hooking::detour_raw_by_name(
            Some(c"kernelbase.dll"),
            c"LoadLibraryExW",
            detour_address(loadlibrary_detour as *const ()),
            Some(&LOAD_LIBRARY_EX_W),
        )
    } {
        Ok(hook) => hook.leak(),
        Err(e) => tracing::error!("hooking LoadLibraryExW failed: {e:?}"),
    }
}

#[cfg(windows)]
type LoadLibraryExW = unsafe extern "C" fn(*const u16, *mut c_void, u32) -> *mut c_void;

/// The original `LoadLibraryExW`, set when it is hooked.
#[cfg(windows)]
static LOAD_LIBRARY_EX_W: hooking::Original<LoadLibraryExW> = hooking::Original::new();

#[cfg(windows)]
extern "C" fn loadlibrary_detour(
    filename: *const u16,
    file: *mut c_void,
    flags: u32,
) -> *mut c_void {
    // SAFETY: the detour only runs once the hook that sets it is applied.
    let original = unsafe { LOAD_LIBRARY_EX_W.get() };
    let handle = unsafe { original(filename, file, flags) };
    without_unwinding("the LoadLibraryExW hook", || {
        watch_for_coreclr(filename, handle)
    });
    handle
}

/// After a `LoadLibraryExW`, hooks `coreclr_initialize` if the module just
/// loaded is CoreCLR (by name, or because it exports `coreclr_initialize`).
#[cfg(windows)]
fn watch_for_coreclr(filename: *const u16, handle: *mut c_void) {
    if !handle.is_null() && !INIT_HOOKED.load(Ordering::SeqCst) {
        if !filename.is_null() {
            let mut len = 0;
            while unsafe { *filename.add(len) } != 0 {
                len += 1;
            }
            let name =
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(filename, len) });
            if name.to_ascii_lowercase().contains(CORECLR) {
                tracing::info!("{CORECLR} loaded: {name}");
                hook_coreclr_init();
            }
        }
        // CoreCLR may arrive through a chain (hostfxr -> hostpolicy -> coreclr)
        // whose module name doesn't contain "coreclr", so the filename check
        // above misses it. Probe the just-loaded module for coreclr_initialize,
        // mirroring the dlopen hook's fallback on Unix.
        if !INIT_HOOKED.load(Ordering::SeqCst) && exports_coreclr_initialize(handle) {
            hook_coreclr_init();
        }
    }
}

#[cfg(test)]
mod slot_tests {
    use std::{
        sync::{mpsc, Arc, Barrier},
        time::Duration,
    };

    use super::{HostSlot, Registration};

    #[test]
    fn callbacks_registered_before_the_publish_run_at_the_publish() {
        let slot = HostSlot::<u32>::new();
        let (sender, receiver) = mpsc::channel();
        let early = sender.clone();
        assert_eq!(
            slot.register(Box::new(move |host| early.send(host).unwrap())),
            Registration::Pending
        );
        assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err());
        slot.publish(7);
        assert_eq!(receiver.recv_timeout(Duration::from_secs(5)), Ok(7));
        // A later publish doesn't replace the host.
        slot.publish(8);
        assert_eq!(
            slot.register(Box::new(move |host| sender.send(host).unwrap())),
            Registration::RanNow
        );
        assert_eq!(receiver.recv_timeout(Duration::from_secs(5)), Ok(7));
    }

    #[test]
    fn a_panicking_callback_does_not_stop_the_rest() {
        let slot = HostSlot::<u32>::new();
        let (sender, receiver) = mpsc::channel();
        slot.register(Box::new(|_| panic!("callback failure")));
        slot.register(Box::new(move |host| sender.send(host).unwrap()));
        slot.publish(3);
        assert_eq!(receiver.recv_timeout(Duration::from_secs(5)), Ok(3));
    }

    #[test]
    fn no_callback_is_lost_to_a_concurrent_publish() {
        const REGISTRARS: usize = 16;
        for _ in 0..50 {
            let slot: &'static HostSlot<u32> = Box::leak(Box::new(HostSlot::new()));
            let (sender, receiver) = mpsc::channel();
            let start = Arc::new(Barrier::new(REGISTRARS + 1));
            let threads: Vec<_> = (0..REGISTRARS)
                .map(|_| {
                    let sender = sender.clone();
                    let start = start.clone();
                    std::thread::spawn(move || {
                        start.wait();
                        slot.register(Box::new(move |host| sender.send(host).unwrap()));
                    })
                })
                .collect();
            start.wait();
            slot.publish(1);
            for thread in threads {
                thread.join().unwrap();
            }
            for _ in 0..REGISTRARS {
                assert_eq!(receiver.recv_timeout(Duration::from_secs(5)), Ok(1));
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use native::Library;

    fn mapped(name: &str) -> bool {
        std::fs::read_to_string("/proc/self/maps").is_ok_and(|maps| maps.contains(name))
    }

    #[test]
    fn opens_only_loaded_libraries() {
        // A library a Rust test binary doesn't link; skip if it isn't
        // installed or something already loaded it.
        const NAME: &str = "libbz2.so.1";
        if mapped("libbz2") {
            eprintln!("skipping: {NAME} is already loaded");
            return;
        }
        assert!(Library::loaded(NAME).is_err(), "must not load {NAME}");
        assert!(!mapped("libbz2"), "opening {NAME} loaded it");

        let Ok(loaded) = (unsafe { Library::open(NAME) }) else {
            eprintln!("skipping: {NAME} is not installed");
            return;
        };
        assert!(Library::loaded(NAME).is_ok(), "{NAME} is loaded");
        drop(loaded);
    }
}

#[cfg(test)]
mod hook_attempt_tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::once_until_it_succeeds;

    #[test]
    fn a_failed_attempt_can_be_made_again() {
        let done = AtomicBool::new(false);
        let mut attempts = 0;
        once_until_it_succeeds(&done, || {
            attempts += 1;
            Err("the export is missing".into())
        });
        assert!(!done.load(Ordering::SeqCst));
        once_until_it_succeeds(&done, || {
            attempts += 1;
            Ok(())
        });
        assert!(done.load(Ordering::SeqCst));
        once_until_it_succeeds(&done, || {
            attempts += 1;
            Ok(())
        });
        assert_eq!(attempts, 2, "nothing is attempted after a success");
    }
}
