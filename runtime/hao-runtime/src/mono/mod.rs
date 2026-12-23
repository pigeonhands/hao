//! Hosting Mono through its embedding API.

mod backend;
mod catching_call;
mod catching_helper;
mod element_type;
mod gc_region;
mod handle_call;
mod invoke;
mod invoked_method;
mod lookup;
mod native_signature;
mod object_access;
mod pinning;
mod startup;

use std::{
    collections::HashMap,
    ffi::{c_char, c_int, c_void},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

use native::Library;

use crate::error::{cstring, Error, Result};

type Ptr = *mut c_void;

/// Where to find Mono.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MonoOptions {
    /// Path to the Mono shared library (`libmonosgen-2.0.so`, `mono-2.0-bdwgc.dll`, ...).
    /// Defaults to the system Mono.
    pub library: Option<PathBuf>,
    /// The directory holding the `mono/4.5` class libraries, e.g. `/usr/lib` or a
    /// Unity game's `MonoBleedingEdge/lib`. Defaults to Mono's built in path.
    pub assemblies_dir: Option<PathBuf>,
    /// Mono's config directory, e.g. `/etc`. Defaults to Mono's built in path.
    pub config_dir: Option<PathBuf>,
}

struct Api {
    set_dirs: unsafe extern "C" fn(*const c_char, *const c_char),
    jit_init_version: unsafe extern "C" fn(*const c_char, *const c_char) -> Ptr,
    thread_attach: unsafe extern "C" fn(Ptr) -> Ptr,
    domain_get: unsafe extern "C" fn() -> Ptr,
    gchandle_new: unsafe extern "C" fn(Ptr, c_int) -> u32,
    gchandle_get_target: unsafe extern "C" fn(u32) -> Ptr,
    gchandle_free: unsafe extern "C" fn(u32),
    string_new_utf16: unsafe extern "C" fn(Ptr, *const u16, i32) -> Ptr,
    domain_assembly_open: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    image_open_from_data_with_name:
        unsafe extern "C" fn(*const c_char, u32, c_int, *mut c_int, c_int, *const c_char) -> Ptr,
    image_close: unsafe extern "C" fn(Ptr),
    assembly_load_from_full: unsafe extern "C" fn(Ptr, *const c_char, *mut c_int, c_int) -> Ptr,
    assembly_get_image: unsafe extern "C" fn(Ptr) -> Ptr,
    class_from_name: unsafe extern "C" fn(Ptr, *const c_char, *const c_char) -> Ptr,
    class_get_method_from_name: unsafe extern "C" fn(Ptr, *const c_char, c_int) -> Ptr,
    method_get_unmanaged_thunk: unsafe extern "C" fn(Ptr) -> Ptr,
    compile_method: unsafe extern "C" fn(Ptr) -> Ptr,
    get_root_domain: unsafe extern "C" fn() -> Ptr,
    object_get_class: unsafe extern "C" fn(Ptr) -> Ptr,
    object_get_virtual_method: unsafe extern "C" fn(Ptr, Ptr) -> Ptr,
    runtime_invoke: unsafe extern "C" fn(Ptr, Ptr, *mut Ptr, *mut Ptr) -> Ptr,
    object_unbox: unsafe extern "C" fn(Ptr) -> Ptr,
    class_get_methods: unsafe extern "C" fn(Ptr, *mut Ptr) -> Ptr,
    method_get_name: unsafe extern "C" fn(Ptr) -> *const c_char,
    class_get_name: unsafe extern "C" fn(Ptr) -> *const c_char,
    class_get_namespace: unsafe extern "C" fn(Ptr) -> *const c_char,
    image_get_table_rows: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    class_get: unsafe extern "C" fn(Ptr, u32) -> Ptr,
    get_corlib: unsafe extern "C" fn() -> Ptr,
    // Resolve an already-loaded assembly's image by name (no path needed), and
    // resolve an instance field to its byte offset within the object.
    image_loaded: unsafe extern "C" fn(*const c_char) -> Ptr,
    class_get_field_from_name: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    field_get_offset: unsafe extern "C" fn(Ptr) -> u32,
    // Signature inspection, for picking an overload by its parameter types.
    method_signature: unsafe extern "C" fn(Ptr) -> Ptr,
    signature_get_param_count: unsafe extern "C" fn(Ptr) -> u32,
    signature_get_params: unsafe extern "C" fn(Ptr, *mut Ptr) -> Ptr,
    type_get_name: unsafe extern "C" fn(Ptr) -> *mut c_char,
    free: unsafe extern "C" fn(Ptr),
    // Allocation, base-class walk and exception text, for reflective invokes.
    object_new: unsafe extern "C" fn(Ptr, Ptr) -> Ptr,
    class_get_parent: unsafe extern "C" fn(Ptr) -> Ptr,
    // A reference store the collector is told about: the object, the address
    // of its field, the value. Not every Mono build exports it.
    gc_wbarrier_set_field: Option<unsafe extern "C" fn(Ptr, Ptr, Ptr)>,
    // The object if it is an instance of the class, else null.
    object_isinst: Option<unsafe extern "C" fn(Ptr, Ptr) -> Ptr>,
}

/// The `MONO_TABLE_TYPEDEF` index for `mono_image_get_table_rows`.
const MONO_TABLE_TYPEDEF: c_int = 2;
/// The top byte of a `TypeDef` metadata token.
const MONO_TOKEN_TYPE_DEF: u32 = 0x0200_0000;

/// The three corlib `MonoMethod*` (as `usize`) the `enumerate` walk needs,
/// resolved once so each call avoids a corlib lookup.
struct EnumMethods {
    get_enumerator: usize,
    move_next: usize,
    get_current: usize,
}

pub(crate) struct Mono {
    _library: Library,
    api: Box<Api>,
    /// How many assemblies Mono has loaded since this value was made, when the
    /// library has the hook that counts them.
    assemblies_loaded: Option<&'static AtomicU64>,
    domain: Ptr,
    /// The thread-state transitions, when this Mono has them.
    gc_regions: Option<gc_region::GcRegionApi>,
    images: Mutex<HashMap<String, usize>>,
    enum_methods: OnceLock<EnumMethods>,
    /// The helpers generated for calls that keep what the method throws,
    /// one per shape of call.
    catching_calls: catching_call::CatchingCallHelpers,
    /// `Hao.Rethrower::Rethrow`, generated and compiled on first use.
    rethrow: OnceLock<usize>,
    /// What looks into a method's signature, when this Mono has it.
    signatures: Option<invoked_method::SignatureApi>,
    /// What finds a method by its code and a struct's fields, when this Mono
    /// has it.
    described_code: Option<native_signature::DescribedCodeApi>,
    /// The methods called through the runtime's invoke by name.
    invoked_methods: invoked_method::InvokedMethods,
}

// Mono is thread safe once threads are attached, which every call does.
unsafe impl Send for Mono {}
unsafe impl Sync for Mono {}

/// Has Mono count the assemblies it loads from here on, if `library` exports
/// the hook for that. The counter is never freed: the hook can't be removed.
fn count_assembly_loads(library: &Library) -> Option<&'static AtomicU64> {
    type InstallAssemblyLoadHook =
        unsafe extern "C" fn(unsafe extern "C" fn(Ptr, *const AtomicU64), *const AtomicU64);
    unsafe extern "C" fn assembly_loaded(_assembly: Ptr, counter: *const AtomicU64) {
        // SAFETY: the counter this hook was installed with, which is leaked.
        unsafe { &*counter }.fetch_add(1, Ordering::SeqCst);
    }
    let install =
        *unsafe { library.get::<InstallAssemblyLoadHook>("mono_install_assembly_load_hook") }
            .ok()?;
    let counter: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
    unsafe { install(assembly_loaded, counter) };
    Some(counter)
}

fn default_library() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["mono-2.0-sgen.dll", "mono-2.0-bdwgc.dll"]
    } else if cfg!(target_os = "macos") {
        &["libmonosgen-2.0.dylib"]
    } else {
        &["libmonosgen-2.0.so", "libmonosgen-2.0.so.1"]
    };
    let dirs = [
        "/usr/lib",
        "/usr/local/lib",
        "/usr/lib/x86_64-linux-gnu",
        "/Library/Frameworks/Mono.framework/Versions/Current/lib",
        r"C:\Program Files\Mono\bin",
    ];
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| Path::new(d).join(n)))
        .find(|p| p.exists())
}

/// The file names a game's Mono library goes by, for finding one already
/// loaded when [`MonoOptions::library`] is unset.
const LOADED_LIBRARY_NAMES: &[&str] = &[
    "libmonosgen-2.0.so",
    "libmonosgen-2.0.so.1",
    "libmonobdwgc-2.0.so",
    "libmono-2.0.so",
    "libmonosgen-2.0.dylib",
    "libmonobdwgc-2.0.dylib",
    "mono-2.0-bdwgc.dll",
    "mono-2.0-sgen.dll",
    "mono.dll",
];

/// Copies a Mono-owned C string into an owned `String`. The memory belongs to
/// Mono (interned class/method names), so it is read but never freed. A null
/// pointer, or one holding invalid UTF-8, yields an empty string.
fn cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Attaches the calling thread to `domain` unless it is in it already.
///
/// `mono_thread_attach` on an attached thread is not a no-op: a runtime with
/// cooperative suspension moves the thread to its GC-safe state and then takes
/// the domain lock, and aborts the process when another thread holds that lock
/// at the time. A thread whose current domain is `domain` needs nothing.
///
/// A thread attached here is left GC-safe (see [`gc_region`]), the state of
/// a host thread outside a call, so that it may go on to wait for something.
///
/// # Safety
/// `domain` is a live domain of the runtime `api` and `gc_regions` were
/// resolved from.
unsafe fn attach_to_domain(api: &Api, gc_regions: Option<&gc_region::GcRegionApi>, domain: Ptr) {
    if unsafe { (api.domain_get)() } != domain {
        unsafe { (api.thread_attach)(domain) };
        if let Some(gc_regions) = gc_regions {
            // SAFETY: the thread was attached just now, by native code, so
            // no managed frame of it relies on it being GC-unsafe.
            unsafe { gc_regions.leave_thread_safe() };
        }
    }
}

impl Mono {
    /// Opens the Mono library and resolves its symbols, without initialising it.
    fn open(options: &MonoOptions) -> Result<(Library, Api)> {
        let path = options
            .library
            .clone()
            .or_else(default_library)
            .ok_or_else(|| Error::NotFound("the Mono runtime library".into()))?;
        let library = unsafe { Library::open(&path) }
            .map_err(|e| Error::Library(path.display().to_string(), e))?;
        Self::resolve_api(library)
    }

    /// The Mono libraries the process has already loaded: `options.library`,
    /// or else each one that goes by a usual Mono library name. None is
    /// loaded here.
    fn find_loaded(options: &MonoOptions) -> Result<Vec<Library>> {
        if let Some(path) = &options.library {
            let library =
                Library::loaded(path).map_err(|e| Error::Library(path.display().to_string(), e))?;
            return Ok(vec![library]);
        }
        let loaded: Vec<Library> = LOADED_LIBRARY_NAMES
            .iter()
            .filter_map(|name| Library::loaded(name).ok())
            .collect();
        if loaded.is_empty() {
            return Err(Error::NotFound(
                "a loaded Mono runtime library (set MonoOptions::library)".into(),
            ));
        }
        Ok(loaded)
    }

    /// Resolves the embedding API from an opened Mono library.
    fn resolve_api(library: Library) -> Result<(Library, Api)> {
        macro_rules! symbol {
            ($name:literal) => {
                *unsafe { library.get($name) }.map_err(|e| Error::Library($name.into(), e))?
            };
        }
        let api = Api {
            set_dirs: symbol!("mono_set_dirs"),
            jit_init_version: symbol!("mono_jit_init_version"),
            thread_attach: symbol!("mono_thread_attach"),
            domain_get: symbol!("mono_domain_get"),
            gchandle_new: symbol!("mono_gchandle_new"),
            gchandle_get_target: symbol!("mono_gchandle_get_target"),
            gchandle_free: symbol!("mono_gchandle_free"),
            string_new_utf16: symbol!("mono_string_new_utf16"),
            domain_assembly_open: symbol!("mono_domain_assembly_open"),
            image_open_from_data_with_name: symbol!("mono_image_open_from_data_with_name"),
            image_close: symbol!("mono_image_close"),
            assembly_load_from_full: symbol!("mono_assembly_load_from_full"),
            assembly_get_image: symbol!("mono_assembly_get_image"),
            class_from_name: symbol!("mono_class_from_name"),
            class_get_method_from_name: symbol!("mono_class_get_method_from_name"),
            method_get_unmanaged_thunk: symbol!("mono_method_get_unmanaged_thunk"),
            compile_method: symbol!("mono_compile_method"),
            get_root_domain: symbol!("mono_get_root_domain"),
            object_get_class: symbol!("mono_object_get_class"),
            object_get_virtual_method: symbol!("mono_object_get_virtual_method"),
            runtime_invoke: symbol!("mono_runtime_invoke"),
            object_unbox: symbol!("mono_object_unbox"),
            class_get_methods: symbol!("mono_class_get_methods"),
            method_get_name: symbol!("mono_method_get_name"),
            class_get_name: symbol!("mono_class_get_name"),
            class_get_namespace: symbol!("mono_class_get_namespace"),
            image_get_table_rows: symbol!("mono_image_get_table_rows"),
            class_get: symbol!("mono_class_get"),
            get_corlib: symbol!("mono_get_corlib"),
            image_loaded: symbol!("mono_image_loaded"),
            class_get_field_from_name: symbol!("mono_class_get_field_from_name"),
            field_get_offset: symbol!("mono_field_get_offset"),
            method_signature: symbol!("mono_method_signature"),
            signature_get_param_count: symbol!("mono_signature_get_param_count"),
            signature_get_params: symbol!("mono_signature_get_params"),
            type_get_name: symbol!("mono_type_get_name"),
            free: symbol!("mono_free"),
            object_new: symbol!("mono_object_new"),
            class_get_parent: symbol!("mono_class_get_parent"),
            gc_wbarrier_set_field: unsafe { library.get("mono_gc_wbarrier_set_field") }
                .ok()
                .map(|symbol| *symbol),
            object_isinst: unsafe { library.get("mono_object_isinst") }
                .ok()
                .map(|symbol| *symbol),
        };
        Ok((library, api))
    }

    /// Attaches to a Mono runtime already running in this process, for a mod
    /// loaded into a Unity Mono game. `options.library` names the game's own
    /// Mono (e.g. `MonoBleedingEdge/.../libmonobdwgc-2.0.so`); without it the
    /// loaded libraries with a usual Mono name are tried until one has a
    /// runtime running: a process can have a second Mono that something
    /// loaded and never started. Only an already-loaded library is used:
    /// attaching never loads a Mono, so it fails when none is running, or
    /// when the one that is has not finished starting (see [`startup`]).
    pub fn attach(options: &MonoOptions) -> Result<Self> {
        let mut first_failure = None;
        for library in Self::find_loaded(options)? {
            match Self::attach_to(library) {
                Ok(mono) => return Ok(mono),
                Err(error) => {
                    tracing::debug!("a loaded Mono was passed over: {error}");
                    first_failure.get_or_insert(error);
                }
            }
        }
        Err(first_failure
            .unwrap_or_else(|| Error::NotFound("a loaded Mono runtime library".into())))
    }

    /// Attaches to the runtime `library` is running.
    fn attach_to(library: Library) -> Result<Self> {
        let (library, api) = Self::resolve_api(library)?;
        let domain = unsafe { (api.get_root_domain)() };
        if domain.is_null() {
            return Err(Error::Other(
                "no Mono runtime is running in this process".into(),
            ));
        }
        let gc_regions = gc_region::GcRegionApi::resolve(&library);
        if let Some(startup) = startup::StartupApi::resolve(&library) {
            // SAFETY: the root domain of the runtime these were resolved from.
            if !unsafe { startup.has_started(&api, gc_regions.as_ref(), domain) } {
                return Err(Error::Other(
                    "the Mono runtime in this process is still starting".into(),
                ));
            }
        }
        unsafe { attach_to_domain(&api, gc_regions.as_ref(), domain) };
        Ok(Self {
            assemblies_loaded: count_assembly_loads(&library),
            gc_regions,
            signatures: invoked_method::SignatureApi::resolve(&library),
            described_code: native_signature::DescribedCodeApi::resolve(&library),
            _library: library,
            api: Box::new(api),
            domain,
            images: Mutex::new(HashMap::new()),
            enum_methods: OnceLock::new(),
            catching_calls: Default::default(),
            rethrow: OnceLock::new(),
            invoked_methods: Default::default(),
        })
    }

    pub fn new(options: &MonoOptions) -> Result<Self> {
        let (library, api) = Self::open(options)?;

        let assemblies = options
            .assemblies_dir
            .as_ref()
            .map(|p| cstring(&p.to_string_lossy()))
            .transpose()?;
        let config = options
            .config_dir
            .as_ref()
            .map(|p| cstring(&p.to_string_lossy()))
            .transpose()?;
        let domain_name = cstring("hao")?;
        let version = cstring("v4.0.30319")?;
        let domain = unsafe {
            if assemblies.is_some() || config.is_some() {
                let default_config = cstring("/etc")?;
                let default_assemblies = cstring("/usr/lib")?;
                (api.set_dirs)(
                    assemblies.as_ref().unwrap_or(&default_assemblies).as_ptr(),
                    config.as_ref().unwrap_or(&default_config).as_ptr(),
                );
            }
            (api.jit_init_version)(domain_name.as_ptr(), version.as_ptr())
        };
        if domain.is_null() {
            return Err(Error::Other("mono_jit_init_version failed".into()));
        }

        Ok(Self {
            assemblies_loaded: count_assembly_loads(&library),
            gc_regions: gc_region::GcRegionApi::resolve(&library),
            signatures: invoked_method::SignatureApi::resolve(&library),
            described_code: native_signature::DescribedCodeApi::resolve(&library),
            _library: library,
            api: Box::new(api),
            domain,
            images: Mutex::new(HashMap::new()),
            enum_methods: OnceLock::new(),
            catching_calls: Default::default(),
            rethrow: OnceLock::new(),
            invoked_methods: Default::default(),
        })
    }

    /// Attaches the calling thread so it can run managed code. Each thread
    /// calls `mono_thread_attach` once; later calls only check a thread-local
    /// flag.
    pub fn attach_thread(&self) {
        thread_local! {
            static ATTACHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if !ATTACHED.with(std::cell::Cell::get) {
            unsafe { attach_to_domain(&self.api, self.gc_regions.as_ref(), self.domain) };
            ATTACHED.with(|attached| attached.set(true));
        }
    }

    fn register(&self, name: &str, assembly: Ptr) -> Result<()> {
        let image = unsafe { (self.api.assembly_get_image)(assembly) };
        if image.is_null() {
            return Err(Error::Other(format!("{} has no image", name)));
        }
        self.images
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), image as usize);
        Ok(())
    }

    pub fn load_assembly(&self, path: &Path) -> Result<()> {
        self.attach_thread();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let c_path = cstring(&path.to_string_lossy())?;
        let assembly = unsafe { (self.api.domain_assembly_open)(self.domain, c_path.as_ptr()) };
        if assembly.is_null() {
            return Err(Error::NotFound(path.display().to_string()));
        }
        self.register(&name, assembly)
    }

    pub fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.attach_thread();
        let c_name = cstring(name)?;
        let mut status = 0;
        unsafe {
            let image = (self.api.image_open_from_data_with_name)(
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                1,
                &mut status,
                0,
                c_name.as_ptr(),
            );
            if image.is_null() {
                return Err(Error::Other(format!(
                    "could not open image {} ({})",
                    name, status
                )));
            }
            let assembly =
                (self.api.assembly_load_from_full)(image, c_name.as_ptr(), &mut status, 0);
            // A loaded assembly holds its own reference to the image; drop the
            // one `mono_image_open_from_data_with_name` gave us.
            (self.api.image_close)(image);
            if assembly.is_null() {
                return Err(Error::Other(format!(
                    "could not load assembly {} ({})",
                    name, status
                )));
            }
            self.register(name, assembly)
        }
    }
}
