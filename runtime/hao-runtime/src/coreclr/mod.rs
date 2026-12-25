//! Hosting CoreCLR (.NET 8+) by loading `libcoreclr` directly.
//!
//! The runtime is configured in memory, and the delegates hostfxr would hand
//! out come straight from `ComponentActivator` in `System.Private.CoreLib`, so
//! no `.runtimeconfig.json` is needed.

mod fields;
mod gc_safe_region;
mod handle_call;
mod host;
mod invoke;
mod invoke_float_argument;
pub(crate) mod loader;
mod lookup;
mod method_cache;
mod object_access;
mod objects;
mod pinning;
mod rethrow;
#[cfg(unix)]
mod signal_stack;
#[cfg(target_arch = "x86_64")]
mod signature_reader;

use std::{
    ffi::c_void,
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
};

pub use hao::dotnet::module::resolver::find_dotnet_root;
use native::Library;

pub use host::CoreClrOptions;
use host::{coreclr_name, CreateDelegate, Framework, Host};
pub(crate) use invoke::describe_thrown;
use method_cache::MethodCache;

use crate::error::{Error, Result};

/// A `char_t`, the character type the hosting APIs take. Wide on Windows.
#[cfg(windows)]
pub(crate) type CharT = u16;
#[cfg(not(windows))]
pub(crate) type CharT = std::ffi::c_char;

/// Encodes a string as a nul-terminated `char_t` array.
pub(crate) fn wide(value: &str) -> Vec<CharT> {
    #[cfg(windows)]
    return value.encode_utf16().chain([0]).collect();
    #[cfg(not(windows))]
    return value.bytes().map(|b| b as CharT).chain([0]).collect();
}

// Delegates from ComponentActivator.
type GetFunctionPointer = unsafe extern "system" fn(
    *const CharT,
    *const CharT,
    *const CharT,
    *mut c_void,
    *mut c_void,
    *mut *mut c_void,
) -> i32;
type LoadAssemblyBytes =
    unsafe extern "system" fn(*const u8, usize, *const u8, usize, *mut c_void, *mut c_void) -> i32;
type LoadFrom = unsafe extern "system" fn(*const CharT) -> i32;
type GetMethod = unsafe extern "system" fn(*const CharT, *const CharT) -> *mut c_void;
type GetMethodFromLoaded =
    unsafe extern "system" fn(*const CharT, *const CharT, *const CharT) -> *mut c_void;
/// `Hao.Loader::GetFieldFromLoaded`: type, field and assembly names in, the
/// runtime's field descriptor (or null) out.
type GetFieldFromLoaded =
    unsafe extern "system" fn(*const CharT, *const CharT, *const CharT) -> *mut c_void;
type FindMethodFromLoaded = unsafe extern "system" fn(
    *const CharT,
    *const CharT,
    *const CharT,
    i32,
    *const CharT,
) -> *mut c_void;
/// `Hao.Loader::Invoke{I64,F64,F32,F32x4}`: calls `target` with six integer
/// slots and writes its return through the `R` pointer; returns 0, or the
/// `HResult` of the managed exception it caught after writing a description of
/// it through the last pointer (see [`Thrown`]).
type InvokeIntegers<R> =
    unsafe extern "system" fn(usize, u64, u64, u64, u64, u64, u64, *mut R, *mut Thrown) -> i32;
/// `Hao.Loader::InvokeF32x{2,3}`: calls instance method `target` on `this`.
type InvokeOnThis<R> = unsafe extern "system" fn(usize, u64, *mut R, *mut Thrown) -> i32;
/// `Hao.Loader::InvokeWith*`: calls `target(this, value)`; a struct value is
/// passed by pointer and loaded by the helper.
type InvokeWith<V> = unsafe extern "system" fn(usize, u64, V, *mut Thrown) -> i32;
/// Where an `Invoke*` helper leaves the description of the exception it
/// caught: a CoTaskMem UTF-16 string, or null when it couldn't describe it.
type Thrown = *mut CharT;
type GetTypeNames = unsafe extern "system" fn(*const CharT) -> *mut CharT;
type GetMethodNames = unsafe extern "system" fn(*const CharT, *const CharT) -> *mut CharT;
type SuppressGC = unsafe extern "system" fn(i64) -> i64;
type ResumeGC = unsafe extern "system" fn();
type WatchAssemblyLoads = unsafe extern "system" fn(*const AtomicU64);

/// `GetFunctionPointer`'s sentinel for a `[UnmanagedCallersOnly]` method.
const UNMANAGED_CALLERS_ONLY: *const CharT = usize::MAX as *const CharT;

const ACTIVATOR: &[u8] = b"Internal.Runtime.InteropServices.ComponentActivator\0";

fn check(function: &'static str, code: i32) -> Result<()> {
    // An HRESULT, negative on failure.
    if code >= 0 {
        Ok(())
    } else {
        Err(Error::Host {
            function,
            code: code as u32,
        })
    }
}

/// The JIT entry points of the loader's `Coop*` helpers: the invoke helpers
/// without the `[UnmanagedCallersOnly]` prolog, so a thread in cooperative
/// mode can call them. Each has the type of its `Loader` counterpart.
struct CooperativeHelpers {
    invoke_i64: usize,
    invoke_f64: usize,
    invoke_handle: usize,
    invoke_string: usize,
    invoke_on_handle: usize,
    invoke_on_handle_returning_handle: usize,
    invoke_on_handle_returning_string: usize,
    /// The `CoopInvokeVoid{F32,F64}After<n>` helpers.
    void_with_float: invoke_float_argument::CooperativeFloatArgumentHelpers,
}

/// The `Hao.Loader` helpers, built and loaded on first use.
struct Loader {
    /// How many assemblies the runtime has loaded since the loader came up,
    /// counted by the loader's `AssemblyLoad` handler. It outlives this value:
    /// the handler stays subscribed.
    assemblies_loaded: &'static AtomicU64,
    load_from: LoadFrom,
    get_method: GetMethod,
    get_method_from_loaded: GetMethodFromLoaded,
    find_method_from_loaded: FindMethodFromLoaded,
    get_field_from_loaded: GetFieldFromLoaded,
    invoke_i64: InvokeIntegers<u64>,
    invoke_f64: InvokeIntegers<f64>,
    /// Writes a `GCHandle` to the returned object, 0 for `null`.
    invoke_handle: InvokeIntegers<isize>,
    /// Writes a CoTaskMem UTF-16 copy of the returned string, null for `null`.
    invoke_string: InvokeIntegers<usize>,
    /// The first slot is a `GCHandle` whose target is passed.
    invoke_on_handle: InvokeIntegers<u64>,
    /// As `invoke_on_handle`, writing what `invoke_handle` writes.
    invoke_on_handle_returning_handle: InvokeIntegers<isize>,
    /// As `invoke_on_handle`, writing what `invoke_string` writes.
    invoke_on_handle_returning_string: InvokeIntegers<usize>,
    invoke_f32: InvokeIntegers<f32>,
    invoke_f32x4: InvokeIntegers<[f32; 4]>,
    invoke_f32x2: InvokeOnThis<[f32; 2]>,
    invoke_f32x3: InvokeOnThis<[f32; 3]>,
    invoke_with_f32: InvokeWith<f32>,
    invoke_with_f64: InvokeWith<f64>,
    invoke_with_f32x2: InvokeWith<*const [f32; 2]>,
    invoke_with_f32x3: InvokeWith<*const [f32; 3]>,
    get_type_names: GetTypeNames,
    get_method_names: GetMethodNames,
    suppress_gc: SuppressGC,
    resume_gc: ResumeGC,
}

pub(crate) struct CoreClr {
    // Kept so libcoreclr stays loaded when hao started it; `None` when attaching
    // to a runtime the host already started and keeps alive.
    _coreclr: Option<Library>,
    major: u16,
    get_function_pointer: GetFunctionPointer,
    load_assembly_bytes: LoadAssemblyBytes,
    loader: OnceLock<Loader>,
    // Serializes `loader()` initialization so the loader assembly is loaded and
    // its helpers resolved exactly once, even under concurrent first-calls.
    loader_init: std::sync::Mutex<()>,
    // `Hao.Loader::Enumerate`, JIT-compiled and cached by `warm_enumerate`.
    // Resolution is `[UnmanagedCallersOnly]`-based and must happen off a
    // cooperative-mode thread; the cached pointer is then callable on one.
    enumerate: OnceLock<usize>,
    // `Hao.Loader::AllocString`, JIT-compiled and cached on first use.
    alloc_string: OnceLock<usize>,
    // `Marshal.PtrToStringUni(IntPtr, int)`, JIT-compiled and cached on first use.
    string_from_utf16: OnceLock<usize>,
    // The loader's helpers a cooperative-mode thread calls directly, JIT-compiled
    // and cached by `warm_try_call` off such a thread.
    cooperative: OnceLock<CooperativeHelpers>,
    // The loader's `InvokeVoid{F32,F64}After<n>` helpers, each resolved on
    // first use.
    float_argument_helpers: invoke_float_argument::PreemptiveFloatArgumentHelpers,
    // The helpers generated for calls with handles in any argument position,
    // one pair per shape of call.
    handle_calls: handle_call::HandleCallHelpers,
    // `Hao.Loader::FreeHandle`, JIT-compiled and cached on first use.
    free_handle: OnceLock<usize>,
    // `Hao.Loader::Identity`, JIT-compiled and cached on first use.
    identity: OnceLock<usize>,
    // The loader's object helpers, JIT-compiled and cached on first use.
    object_helpers: OnceLock<object_access::ObjectHelperEntries>,
    // The loader's pinning helpers, JIT-compiled and cached on first use.
    pin_helpers: OnceLock<pinning::PinHelperEntries>,
    // `Hao.Loader::Rethrow`, JIT-compiled and cached on first use.
    rethrow: OnceLock<usize>,
    // Native entry points found by the loader's reflection lookups. A prepared
    // method's entry point doesn't change, so each lookup runs once.
    methods: MethodCache,
    #[cfg(target_arch = "x86_64")]
    hook_targets: OnceLock<crate::hook::TargetLookup>,
    #[cfg(target_arch = "x86_64")]
    signature_reader: OnceLock<signature_reader::SignatureReader>,
}

// The ComponentActivator delegates are thread safe.
unsafe impl Send for CoreClr {}
unsafe impl Sync for CoreClr {}

impl CoreClr {
    pub fn new(options: &CoreClrOptions) -> Result<Self> {
        let framework = Framework::find(options)?;
        let path = framework.dir.join(coreclr_name());
        let coreclr = unsafe { Library::open(&path) }
            .map_err(|e| Error::Library(path.display().to_string(), e))?;
        let host = Host::start(&coreclr, &framework, options)?;
        Ok(Self {
            major: framework.major,
            get_function_pointer: host.activator_delegate("GetFunctionPointer")?,
            load_assembly_bytes: host.activator_delegate("LoadAssemblyBytes")?,
            loader: OnceLock::new(),
            loader_init: std::sync::Mutex::new(()),
            enumerate: OnceLock::new(),
            alloc_string: OnceLock::new(),
            string_from_utf16: OnceLock::new(),
            cooperative: OnceLock::new(),
            float_argument_helpers: Default::default(),
            handle_calls: Default::default(),
            free_handle: OnceLock::new(),
            identity: OnceLock::new(),
            object_helpers: OnceLock::new(),
            pin_helpers: OnceLock::new(),
            rethrow: OnceLock::new(),
            methods: MethodCache::default(),
            #[cfg(target_arch = "x86_64")]
            hook_targets: OnceLock::new(),
            #[cfg(target_arch = "x86_64")]
            signature_reader: OnceLock::new(),
            _coreclr: Some(coreclr),
        })
    }

    /// Attaches to a CoreCLR another host (e.g. a game) already started in this
    /// process, using the host handle, domain and `coreclr_create_delegate`
    /// captured as it initialised. `major` is the .NET major version (e.g. 9),
    /// used to build the loader assembly. No new runtime is started.
    pub fn attach(
        handle: *mut c_void,
        domain: u32,
        create_delegate: *const c_void,
        major: u16,
    ) -> Result<Self> {
        let host = Host {
            handle,
            domain,
            create_delegate: unsafe {
                std::mem::transmute::<*const c_void, CreateDelegate>(create_delegate)
            },
        };
        Ok(Self {
            major,
            get_function_pointer: host.activator_delegate("GetFunctionPointer")?,
            load_assembly_bytes: host.activator_delegate("LoadAssemblyBytes")?,
            loader: OnceLock::new(),
            loader_init: std::sync::Mutex::new(()),
            enumerate: OnceLock::new(),
            alloc_string: OnceLock::new(),
            string_from_utf16: OnceLock::new(),
            cooperative: OnceLock::new(),
            float_argument_helpers: Default::default(),
            handle_calls: Default::default(),
            free_handle: OnceLock::new(),
            identity: OnceLock::new(),
            object_helpers: OnceLock::new(),
            pin_helpers: OnceLock::new(),
            rethrow: OnceLock::new(),
            methods: MethodCache::default(),
            #[cfg(target_arch = "x86_64")]
            hook_targets: OnceLock::new(),
            #[cfg(target_arch = "x86_64")]
            signature_reader: OnceLock::new(),
            _coreclr: None,
        })
    }

    /// The `Hao.Loader` helpers, generated with hao and loaded once. Fails on a
    /// thread inside managed code, which can't enter them (see
    /// [`crate::gc_mode`]).
    fn loader(&self) -> Result<&Loader> {
        outside_managed_code("calling a Hao.Loader helper")?;
        if let Some(loader) = self.loader.get() {
            return Ok(loader);
        }
        // Hold the init lock so the side-effecting assembly load and helper
        // resolution below run exactly once, even if several threads reach here
        // before initialization completes. Double-check after acquiring it.
        let _guard = self.loader_init.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(loader) = self.loader.get() {
            return Ok(loader);
        }
        self.load_assembly_bytes(&loader::loader_assembly(self.major)?)?;
        let load_from = self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "LoadFrom")?;
        let get_method = self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "GetMethod")?;
        let get_method_from_loaded =
            self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "GetMethodFromLoaded")?;
        let find_method_from_loaded =
            self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "FindMethodFromLoaded")?;
        // Every helper is resolved through the same entry; `transmute_copy`
        // turns the pointer into the field's own function-pointer type.
        let helper = |name: &str| -> Result<*const c_void> {
            self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", name)
        };
        let get_type_names =
            self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "GetTypeNames")?;
        let get_method_names =
            self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "GetMethodNames")?;
        let suppress_gc = self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "SuppressGC")?;
        let resume_gc = self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", "ResumeGC")?;
        let assemblies_loaded: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
        let watch_assembly_loads = helper("WatchAssemblyLoads")?;
        unsafe {
            std::mem::transmute::<*const c_void, WatchAssemblyLoads>(watch_assembly_loads)(
                assemblies_loaded,
            )
        };
        let loader = unsafe {
            Loader {
                assemblies_loaded,
                load_from: std::mem::transmute::<*const c_void, LoadFrom>(load_from),
                get_method: std::mem::transmute::<*const c_void, GetMethod>(get_method),
                get_method_from_loaded: std::mem::transmute::<*const c_void, GetMethodFromLoaded>(
                    get_method_from_loaded,
                ),
                find_method_from_loaded: std::mem::transmute::<*const c_void, FindMethodFromLoaded>(
                    find_method_from_loaded,
                ),
                get_field_from_loaded: std::mem::transmute_copy(&helper("GetFieldFromLoaded")?),
                invoke_i64: std::mem::transmute_copy(&helper("InvokeI64")?),
                invoke_f64: std::mem::transmute_copy(&helper("InvokeF64")?),
                invoke_handle: std::mem::transmute_copy(&helper("InvokeHandle")?),
                invoke_string: std::mem::transmute_copy(&helper("InvokeString")?),
                invoke_on_handle: std::mem::transmute_copy(&helper("InvokeOnHandle")?),
                invoke_on_handle_returning_handle: std::mem::transmute_copy(&helper(
                    "InvokeOnHandleReturningHandle",
                )?),
                invoke_on_handle_returning_string: std::mem::transmute_copy(&helper(
                    "InvokeOnHandleReturningString",
                )?),
                invoke_f32: std::mem::transmute_copy(&helper("InvokeF32")?),
                invoke_f32x4: std::mem::transmute_copy(&helper("InvokeF32x4")?),
                invoke_f32x2: std::mem::transmute_copy(&helper("InvokeF32x2")?),
                invoke_f32x3: std::mem::transmute_copy(&helper("InvokeF32x3")?),
                invoke_with_f32: std::mem::transmute_copy(&helper("InvokeWithF32")?),
                invoke_with_f64: std::mem::transmute_copy(&helper("InvokeWithF64")?),
                invoke_with_f32x2: std::mem::transmute_copy(&helper("InvokeWithF32x2")?),
                invoke_with_f32x3: std::mem::transmute_copy(&helper("InvokeWithF32x3")?),
                get_type_names: std::mem::transmute::<*const c_void, GetTypeNames>(get_type_names),
                get_method_names: std::mem::transmute::<*const c_void, GetMethodNames>(
                    get_method_names,
                ),
                suppress_gc: std::mem::transmute::<*const c_void, SuppressGC>(suppress_gc),
                resume_gc: std::mem::transmute::<*const c_void, ResumeGC>(resume_gc),
            }
        };
        // We hold the init lock and double-checked above, so no other thread can
        // have set it; this initializes exactly once.
        let _ = self.loader.set(loader);
        Ok(self.loader.get().expect("loader just initialized"))
    }

    /// Loads with `Assembly.LoadFrom`, so dependencies next to the assembly
    /// are found. `ComponentActivator.LoadAssembly` would need hostfxr.
    pub fn load_assembly(&self, path: &Path) -> Result<()> {
        let load_from = self.loader()?.load_from;
        check("Assembly.LoadFrom", unsafe {
            load_from(wide(&path.to_string_lossy()).as_ptr())
        })
    }

    pub fn load_assembly_bytes(&self, bytes: &[u8]) -> Result<()> {
        outside_managed_code("loading an assembly")?;
        let code = unsafe {
            (self.load_assembly_bytes)(
                bytes.as_ptr(),
                bytes.len(),
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        check("load_assembly_bytes", code)
    }

    /// A pointer to a static `[UnmanagedCallersOnly]` method.
    pub fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        outside_managed_code("resolving an [UnmanagedCallersOnly] method")?;
        let full_type = wide(&format!("{}, {}", type_name, assembly));
        let method_name = wide(method);
        let mut function = ptr::null_mut();
        let code = unsafe {
            (self.get_function_pointer)(
                full_type.as_ptr(),
                method_name.as_ptr(),
                UNMANAGED_CALLERS_ONLY,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut function,
            )
        };
        // GetFunctionPointer returns COR_E_INVALIDOPERATION for a method that
        // isn't [UnmanagedCallersOnly]. Point at the method that handles those.
        if code as u32 == 0x8013_1509 {
            return Err(Error::Other(format!(
                "{}::{} is not [UnmanagedCallersOnly]; use Runtime::method_pointer to call it",
                type_name, method
            )));
        }
        check("get_function_pointer", code)?;
        Ok(function)
    }

    /// Where the hook module keeps its lookup helpers.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn hook_targets(&self) -> &OnceLock<crate::hook::TargetLookup> {
        &self.hook_targets
    }

    /// The .NET major version this runtime was started or attached with.
    pub fn major(&self) -> u16 {
        self.major
    }

    /// Returns `\n`-separated type full names from a loaded assembly.
    pub fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        let asm_w = wide(assembly);
        let ptr = unsafe { (self.loader()?.get_type_names)(asm_w.as_ptr()) };
        if ptr.is_null() {
            return Err(Error::NotFound(format!(
                "no types in loaded assembly \"{}\"",
                assembly,
            )));
        }
        let s = read_cotask_utf16(ptr);
        Ok(s.lines().map(String::from).collect())
    }

    /// Returns `\n`-separated method names from a type in a loaded assembly.
    pub fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        let type_w = wide(type_name);
        let asm_w = wide(assembly);
        let ptr = unsafe { (self.loader()?.get_method_names)(type_w.as_ptr(), asm_w.as_ptr()) };
        if ptr.is_null() {
            return Err(Error::NotFound(format!(
                "no methods for {} in loaded assembly \"{}\"",
                type_name, assembly,
            )));
        }
        let s = read_cotask_utf16(ptr);
        Ok(s.lines().map(String::from).collect())
    }
}

pub(super) const LOADER_ASSEMBLY: &str = "Hao.Loader";

/// Fails with [`Error::Other`] when the calling thread is marked as inside
/// managed code (cooperative GC mode, in a raw detour), where `operation` — which enters managed
/// code through an `[UnmanagedCallersOnly]` entry point — would abort the
/// process instead. Every such call asks this first, so it also prepares the
/// thread for one.
fn outside_managed_code(operation: &str) -> Result<()> {
    if crate::gc_mode::is_cooperative() {
        return Err(Error::Other(format!(
            "{operation} is not possible inside a raw detour (the thread is already in \
             managed code); resolve bindings beforehand with Runtime::resolve_all"
        )));
    }
    make_room_for_signals();
    Ok(())
}

/// Makes sure a null reference in managed code is thrown as an exception on the
/// calling thread (see [`signal_stack`]). Windows uses no signals.
fn make_room_for_signals() {
    #[cfg(unix)]
    signal_stack::make_room_for_signals();
}

/// Reads a null-terminated UTF-16 LE string from a `CoTaskMem`-allocated
/// pointer and frees the memory.  `Marshal.StringToCoTaskMemUni` always
/// writes UTF-16 on all platforms.
pub(crate) fn read_cotask_utf16(ptr: *mut CharT) -> String {
    unsafe {
        let mut len = 0usize;
        let base = ptr as *const u16;
        while *base.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(base, len);
        let result = String::from_utf16_lossy(slice);
        free_cotask(ptr as *mut c_void);
        result
    }
}

/// Frees memory from `Marshal.AllocCoTaskMem` (and the `StringToCoTaskMem*`
/// family): the COM task allocator on Windows, `malloc` elsewhere.
///
/// # Safety
/// `ptr` must come from that allocator and not have been freed.
unsafe fn free_cotask(ptr: *mut c_void) {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Com::CoTaskMemFree(ptr)
    };
    #[cfg(not(windows))]
    {
        extern "C" {
            fn free(ptr: *mut c_void);
        }
        unsafe { free(ptr) };
    }
}

impl crate::backend::RuntimeBackend for CoreClr {
    fn assemblies_loaded(&self) -> Option<u64> {
        // Counted from when the loader comes up; nothing is looked up without it.
        self.loader
            .get()
            .map(|loader| loader.assemblies_loaded.load(Ordering::SeqCst))
    }

    fn backend(&self) -> crate::Backend {
        crate::Backend::CoreClr
    }

    /// CoreCLR attaches a thread by itself; only its signal stack may be too small.
    fn attach_thread(&self) {
        make_room_for_signals();
    }

    fn load_assembly(&self, path: &Path) -> Result<()> {
        CoreClr::load_assembly(self, path)
    }

    fn load_assembly_bytes(&self, _name: &str, bytes: &[u8]) -> Result<()> {
        CoreClr::load_assembly_bytes(self, bytes)
    }

    fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        CoreClr::function_pointer(self, assembly, type_name, method)
    }

    fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        CoreClr::method_pointer(self, assembly, type_name, method)
    }

    fn method_pointer_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        CoreClr::method_pointer_from_loaded(self, assembly, type_name, method)
    }

    #[cfg(feature = "hao")]
    fn corlib_method_pointer(
        &self,
        namespace: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        let full_name = if namespace.is_empty() {
            type_name.to_string()
        } else {
            format!("{namespace}.{type_name}")
        };
        self.find_method_from_loaded(
            "System.Private.CoreLib",
            &full_name,
            method,
            param_count,
            &[],
        )
    }

    fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        self.find_method_from_loaded(assembly, type_name, method, param_count, &[])
    }

    fn find_method_by_parameter_types(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void> {
        self.find_method_from_loaded(
            assembly,
            type_name,
            method,
            param_count,
            leading_parameter_types,
        )
    }

    fn new_string_handle(&self, text: &str) -> Result<isize> {
        CoreClr::new_string_handle(self, text)
    }

    fn new_managed_string(&self, value: &str) -> Result<usize> {
        self.alloc_string(value)
    }

    fn suppress_gc(&self, budget: i64) -> Result<bool> {
        CoreClr::suppress_gc(self, budget)
    }

    fn resume_gc(&self) -> Result<()> {
        CoreClr::resume_gc(self)
    }

    fn warm_enumerate(&self) -> Result<()> {
        CoreClr::warm_enumerate(self)
    }

    fn enumerate(&self, object: usize) -> Result<Vec<usize>> {
        CoreClr::enumerate(self, object)
    }

    fn dotnet_major(&self) -> Option<u16> {
        Some(self.major())
    }

    fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        CoreClr::type_names(self, assembly)
    }

    fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        CoreClr::method_names(self, assembly, type_name)
    }

    fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        CoreClr::field_offset(self, assembly, type_name, field)
    }

    unsafe fn call_returning_handle(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<isize> {
        CoreClr::call_returning_handle(self, method_pointer, arguments)
    }

    unsafe fn call_returning_string(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        CoreClr::call_returning_string(self, method_pointer, arguments)
    }

    unsafe fn call_on_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<u64> {
        CoreClr::call_on_handle(self, method_pointer, receiver, arguments)
    }

    unsafe fn call_on_handle_returning_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<isize> {
        CoreClr::call_on_handle_returning_handle(self, method_pointer, receiver, arguments)
    }

    unsafe fn call_on_handle_returning_string(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        CoreClr::call_on_handle_returning_string(self, method_pointer, receiver, arguments)
    }

    unsafe fn call_with_handles(
        &self,
        method_pointer: usize,
        arguments: &[crate::handle_call::HandleCallArgument<'_>],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<crate::handle_call::RawHandleCallResult> {
        CoreClr::call_with_handles(self, method_pointer, arguments, result_kind)
    }

    unsafe fn call_with_handles_keeping_exception(
        &self,
        method_pointer: usize,
        arguments: &[crate::handle_call::HandleCallArgument<'_>],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<crate::caught_exception::RawHandleCallOutcome> {
        CoreClr::call_with_handles_keeping_exception(self, method_pointer, arguments, result_kind)
    }

    fn rethrow_entry(&self) -> Result<usize> {
        CoreClr::rethrow_entry(self)
    }

    fn warm_handle_call(
        &self,
        argument_kinds: &[crate::handle_call::HandleCallArgumentKind],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<()> {
        CoreClr::warm_handle_call(self, argument_kinds, result_kind)
    }

    fn free_object_handle(&self, handle: isize) -> Result<()> {
        self.free_handle(handle)
    }

    unsafe fn object_handle_from_address(&self, object_address: usize) -> Result<isize> {
        CoreClr::handle_from_object_address(self, object_address)
    }

    fn object_handle_target_address(&self, handle: isize) -> Result<usize> {
        self.handle_target_address(handle)
    }

    fn clone_object_handle(&self, handle: isize) -> Result<isize> {
        self.clone_handle(handle)
    }

    unsafe fn read_object_field(&self, handle: isize, field_offset: usize) -> Result<isize> {
        CoreClr::read_object_field(self, handle, field_offset)
    }

    unsafe fn write_object_field(
        &self,
        handle: isize,
        field_offset: usize,
        value: isize,
    ) -> Result<()> {
        CoreClr::write_object_field(self, handle, field_offset, value)
    }

    fn enumerate_object_handles(&self, handle: isize, limit: usize) -> Result<Vec<isize>> {
        CoreClr::enumerate_object_handles(self, handle, limit)
    }

    fn is_same_object(&self, first: isize, second: isize) -> Result<bool> {
        CoreClr::is_same_object(self, first, second)
    }

    fn pin_object(&self, handle: isize) -> Result<(isize, usize)> {
        CoreClr::pin_object(self, handle)
    }

    unsafe fn with_pinned_object(
        &self,
        handle: isize,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        unsafe { CoreClr::with_pinned_object(self, handle, callback, context) }
    }

    unsafe fn in_gc_safe_region(
        &self,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        unsafe { CoreClr::in_gc_safe_region(self, callback, context) }
    }

    fn can_hold_objects(&self) -> bool {
        crate::gc_mode::is_cooperative()
    }

    fn can_call_here(&self) -> bool {
        !crate::gc_mode::is_cooperative() || self.is_warm()
    }

    #[cfg(target_arch = "x86_64")]
    fn describe_method_of_code(
        &self,
        code: usize,
    ) -> Result<crate::native_signature::DescribedMethod> {
        CoreClr::describe_method_of_code(self, code)
    }

    #[cfg(target_arch = "x86_64")]
    fn describe_struct(
        &self,
        structure: crate::native_signature::StructHandle,
    ) -> Result<crate::native_signature::DescribedStruct> {
        CoreClr::describe_struct(self, structure)
    }

    fn as_coreclr(&self) -> Option<&CoreClr> {
        Some(self)
    }
}
