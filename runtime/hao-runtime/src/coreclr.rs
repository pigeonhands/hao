//! Hosting CoreCLR (.NET 8+) by loading `libcoreclr` directly.
//!
//! The runtime is configured in memory, and the delegates hostfxr would hand
//! out come straight from `ComponentActivator` in `System.Private.CoreLib`, so
//! no `.runtimeconfig.json` is needed.

use std::{
    collections::HashMap,
    ffi::{c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock},
};

pub use hao::dotnet::module::resolver::find_dotnet_root;
use native::Library;

use crate::error::{cstring, Error, Result};
use crate::math::{Vector2, Vector3};

/// A `char_t`, the character type the hosting APIs take. Wide on Windows.
#[cfg(windows)]
pub(crate) type CharT = u16;
#[cfg(not(windows))]
pub(crate) type CharT = c_char;

/// Encodes a string as a nul-terminated `char_t` array.
pub(crate) fn wide(value: &str) -> Vec<CharT> {
    #[cfg(windows)]
    return value.encode_utf16().chain([0]).collect();
    #[cfg(not(windows))]
    return value.bytes().map(|b| b as CharT).chain([0]).collect();
}

// coreclr_initialize / coreclr_create_delegate.
type Initialize = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    i32,
    *const *const c_char,
    *const *const c_char,
    *mut *mut c_void,
    *mut u32,
) -> i32;
type CreateDelegate = unsafe extern "C" fn(
    *mut c_void,
    u32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut *mut c_void,
) -> i32;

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
type FindMethodFromLoaded = unsafe extern "system" fn(
    *const CharT,
    *const CharT,
    *const CharT,
    i32,
    *const CharT,
) -> *mut c_void;
/// `Hao.Loader::Invoke{I64,F64,F32,F32x4}`: calls `target` with six integer
/// slots and writes its return to the last pointer; returns 0 or the `HResult`
/// of the managed exception it caught.
type InvokeIntegers<R> =
    unsafe extern "system" fn(usize, u64, u64, u64, u64, u64, u64, *mut R) -> i32;
/// `Hao.Loader::InvokeF32x{2,3}`: calls instance method `target` on `this`.
type InvokeOnThis<R> = unsafe extern "system" fn(usize, u64, *mut R) -> i32;
/// `Hao.Loader::InvokeWith*`: calls `target(this, value)`; a struct value is
/// passed by pointer and loaded by the helper.
type InvokeWith<V> = unsafe extern "system" fn(usize, u64, V) -> i32;
type GetTypeNames = unsafe extern "system" fn(*const CharT) -> *mut CharT;
type GetMethodNames = unsafe extern "system" fn(*const CharT, *const CharT) -> *mut CharT;
type SuppressGC = unsafe extern "system" fn(i64) -> i64;
type ResumeGC = unsafe extern "system" fn();
/// `Hao.Loader::Enumerate` — `object[] Enumerate(object)`. Non-`[UnmanagedCallersOnly]`
/// so it is callable from a cooperative-mode thread; both the argument and the
/// returned `object[]` cross as the object's address.
type Enumerate = unsafe extern "system" fn(usize) -> usize;
/// `Hao.Loader::AllocString` — `object AllocString(IntPtr utf16)`. Non-`[UnmanagedCallersOnly]`,
/// so it can be called directly from a cooperative-mode thread (and through the
/// `InvokeI64` helper from any other); the returned string crosses back as its
/// raw object address.
type AllocString = unsafe extern "system" fn(usize) -> usize;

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

/// Where to find .NET and which framework version to run.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct CoreClrOptions {
    /// Defaults to `DOTNET_ROOT` or the standard install locations.
    pub dotnet_root: Option<PathBuf>,
    /// A `Microsoft.NETCore.App` version such as `9.0.21`. Defaults to the newest installed.
    pub framework_version: Option<String>,
    /// Whether methods start as quickly compiled code and are recompiled,
    /// optimized, once they turn out to be called often. `None` leaves it to the
    /// runtime, which does.
    ///
    /// With `Some(false)` a method is compiled once, optimized, and its native
    /// code never changes. Start-up gets slower. An optimized method is more
    /// often too short to hook, and is inlined into its callers from the start.
    ///
    /// Sets the `System.Runtime.TieredCompilation` runtime property; the
    /// `DOTNET_TieredCompilation` environment variable takes precedence.
    pub tiered_compilation: Option<bool>,
}

fn parse_version(name: &str) -> Vec<u32> {
    name.split(['.', '-'])
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

fn newest_dir(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .max_by_key(|p| parse_version(&p.file_name().unwrap_or_default().to_string_lossy()))
}

fn coreclr_name() -> &'static str {
    if cfg!(windows) {
        "coreclr.dll"
    } else if cfg!(target_os = "macos") {
        "libcoreclr.dylib"
    } else {
        "libcoreclr.so"
    }
}

/// A resolved `Microsoft.NETCore.App` framework directory.
struct Framework {
    dir: PathBuf,
    major: u16,
}

impl Framework {
    fn find(options: &CoreClrOptions) -> Result<Self> {
        let root = options
            .dotnet_root
            .clone()
            .or_else(find_dotnet_root)
            .ok_or_else(|| Error::NotFound("a .NET installation (set DOTNET_ROOT)".into()))?;
        let frameworks = root.join("shared").join("Microsoft.NETCore.App");
        let dir = match &options.framework_version {
            Some(v) => frameworks.join(v),
            None => newest_dir(&frameworks).ok_or_else(|| {
                Error::NotFound(format!("Microsoft.NETCore.App in {}", root.display()))
            })?,
        };
        let version = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let major = parse_version(&version)[0] as u16;
        if major < 8 {
            return Err(Error::Other(format!(
                "hosting needs .NET 8 or newer, found {}",
                version
            )));
        }
        Ok(Self { dir, major })
    }

    /// The runtime properties CoreCLR needs: the trusted assemblies, where to
    /// find native libraries, and the hosting switch the delegates need.
    fn properties(&self, options: &CoreClrOptions) -> Result<Vec<(&'static str, String)>> {
        let separator = if cfg!(windows) { ";" } else { ":" };
        let trusted = std::fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "dll"))
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(separator);
        let exe = std::env::current_exe()?;
        let app_dir = exe.parent().unwrap_or(Path::new("."));
        let mut properties = vec![
            ("TRUSTED_PLATFORM_ASSEMBLIES", trusted),
            (
                "NATIVE_DLL_SEARCH_DIRECTORIES",
                format!("{}{}", self.dir.display(), separator),
            ),
            (
                "APP_CONTEXT_BASE_DIRECTORY",
                format!("{}{}", app_dir.display(), std::path::MAIN_SEPARATOR),
            ),
            (
                "System.Runtime.InteropServices.EnableConsumingManagedCodeFromNativeHosting",
                "true".into(),
            ),
        ];
        if let Some(enabled) = options.tiered_compilation {
            properties.push(("System.Runtime.TieredCompilation", enabled.to_string()));
        }
        Ok(properties)
    }
}

/// A started runtime's host handle, used to fetch delegates.
struct Host {
    handle: *mut c_void,
    domain: u32,
    create_delegate: CreateDelegate,
}

impl Host {
    /// Starts the runtime from `library` with `framework`'s properties and
    /// what `options` adds to them.
    fn start(library: &Library, framework: &Framework, options: &CoreClrOptions) -> Result<Self> {
        let properties = framework.properties(options)?;
        let keys = properties
            .iter()
            .map(|(k, _)| cstring(k))
            .collect::<Result<Vec<_>>>()?;
        let values = properties
            .iter()
            .map(|(_, v)| cstring(v.as_str()))
            .collect::<Result<Vec<_>>>()?;
        let key_ptrs = keys.iter().map(|k| k.as_ptr()).collect::<Vec<_>>();
        let value_ptrs = values.iter().map(|v| v.as_ptr()).collect::<Vec<_>>();
        let exe = cstring(&std::env::current_exe()?.to_string_lossy())?;

        unsafe {
            let initialize: Initialize = *library
                .get(c"coreclr_initialize")
                .map_err(|e| Error::Library("coreclr_initialize".into(), e))?;
            let create_delegate: CreateDelegate = *library
                .get(c"coreclr_create_delegate")
                .map_err(|e| Error::Library("coreclr_create_delegate".into(), e))?;
            let (mut handle, mut domain) = (ptr::null_mut(), 0);
            let code = initialize(
                exe.as_ptr(),
                c"hao-runtime".as_ptr(),
                key_ptrs.len() as i32,
                key_ptrs.as_ptr(),
                value_ptrs.as_ptr(),
                &mut handle,
                &mut domain,
            );
            check("coreclr_initialize", code)?;
            Ok(Self {
                handle,
                domain,
                create_delegate,
            })
        }
    }

    /// A delegate for a static method of `ComponentActivator`.
    fn activator_delegate<T>(&self, method: &'static str) -> Result<T> {
        let name = cstring(method)?;
        let mut delegate = ptr::null_mut();
        let code = unsafe {
            (self.create_delegate)(
                self.handle,
                self.domain,
                c"System.Private.CoreLib".as_ptr(),
                ACTIVATOR.as_ptr().cast(),
                name.as_ptr(),
                &mut delegate,
            )
        };
        check(method, code)?;
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
        Ok(unsafe { std::mem::transmute_copy(&delegate) })
    }
}

/// Which loader helper resolved a method, part of a [`MethodKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MethodLookup {
    /// `GetMethod`: `Type.GetType` by assembly-qualified name.
    ByTypeName,
    /// `GetMethodFromLoaded`: the type from the loaded assembly, method by name.
    FromLoaded,
    /// `FindMethodFromLoaded`: by name, parameter count and first parameter.
    ByArity { param_count: i32 },
}

/// A method lookup whose native entry point is cached in
/// [`CoreClr::methods`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MethodKey {
    lookup: MethodLookup,
    assembly: String,
    type_name: String,
    method: String,
    first_param: Option<String>,
}

impl MethodKey {
    fn new(lookup: MethodLookup, assembly: &str, type_name: &str, method: &str) -> Self {
        Self {
            lookup,
            assembly: assembly.to_string(),
            type_name: type_name.to_string(),
            method: method.to_string(),
            first_param: None,
        }
    }
}

/// The `Hao.Loader` helpers, built and loaded on first use.
struct Loader {
    load_from: LoadFrom,
    get_method: GetMethod,
    get_method_from_loaded: GetMethodFromLoaded,
    find_method_from_loaded: FindMethodFromLoaded,
    invoke_i64: InvokeIntegers<u64>,
    invoke_f64: InvokeIntegers<f64>,
    invoke_f32: InvokeIntegers<f32>,
    invoke_f32x4: InvokeIntegers<[f32; 4]>,
    invoke_f32x2: InvokeOnThis<Vector2>,
    invoke_f32x3: InvokeOnThis<Vector3>,
    invoke_with_f32: InvokeWith<f32>,
    invoke_with_f64: InvokeWith<f64>,
    invoke_with_f32x2: InvokeWith<*const Vector2>,
    invoke_with_f32x3: InvokeWith<*const Vector3>,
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
    // `Hao.Loader::CoopInvoke{I64,F64}` — the non-`[UnmanagedCallersOnly]` twins
    // of the invoke helpers, JIT-compiled and cached (via `warm_try_call`, off a
    // cooperative-mode thread) so [`try_call`](Self::try_call) can invoke a
    // target through their managed `try`/`catch` from a cooperative-mode thread,
    // turning a managed exception into an error instead of a process abort.
    coop_invoke_i64: OnceLock<usize>,
    coop_invoke_f64: OnceLock<usize>,
    // Native entry points found by the loader's reflection lookups. A prepared
    // method's entry point doesn't change, so each lookup runs once; failures
    // aren't cached (the assembly may load later).
    methods: Mutex<HashMap<MethodKey, usize>>,
    #[cfg(target_arch = "x86_64")]
    hook_targets: OnceLock<crate::hook::TargetLookup>,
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
            coop_invoke_i64: OnceLock::new(),
            coop_invoke_f64: OnceLock::new(),
            methods: Mutex::new(HashMap::new()),
            #[cfg(target_arch = "x86_64")]
            hook_targets: OnceLock::new(),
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
            coop_invoke_i64: OnceLock::new(),
            coop_invoke_f64: OnceLock::new(),
            methods: Mutex::new(HashMap::new()),
            #[cfg(target_arch = "x86_64")]
            hook_targets: OnceLock::new(),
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
        self.load_assembly_bytes(&crate::loader::loader_assembly(self.major)?)?;
        let load_from = self.function_pointer(LOADER, "Hao.Loader", "LoadFrom")?;
        let get_method = self.function_pointer(LOADER, "Hao.Loader", "GetMethod")?;
        let get_method_from_loaded =
            self.function_pointer(LOADER, "Hao.Loader", "GetMethodFromLoaded")?;
        let find_method_from_loaded =
            self.function_pointer(LOADER, "Hao.Loader", "FindMethodFromLoaded")?;
        // Every helper is resolved through the same entry; `transmute_copy`
        // turns the pointer into the field's own function-pointer type.
        let helper = |name: &str| -> Result<*const c_void> {
            self.function_pointer(LOADER, "Hao.Loader", name)
        };
        let get_type_names = self.function_pointer(LOADER, "Hao.Loader", "GetTypeNames")?;
        let get_method_names = self.function_pointer(LOADER, "Hao.Loader", "GetMethodNames")?;
        let suppress_gc = self.function_pointer(LOADER, "Hao.Loader", "SuppressGC")?;
        let resume_gc = self.function_pointer(LOADER, "Hao.Loader", "ResumeGC")?;
        let loader = unsafe {
            Loader {
                load_from: std::mem::transmute::<*const c_void, LoadFrom>(load_from),
                get_method: std::mem::transmute::<*const c_void, GetMethod>(get_method),
                get_method_from_loaded: std::mem::transmute::<*const c_void, GetMethodFromLoaded>(
                    get_method_from_loaded,
                ),
                find_method_from_loaded: std::mem::transmute::<*const c_void, FindMethodFromLoaded>(
                    find_method_from_loaded,
                ),
                invoke_i64: std::mem::transmute_copy(&helper("InvokeI64")?),
                invoke_f64: std::mem::transmute_copy(&helper("InvokeF64")?),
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

    /// A native-callable pointer to a static method, whether or not it is
    /// `[UnmanagedCallersOnly]`. The method is JIT-compiled first (so IL patched
    /// before the assembly was loaded takes effect), and the pointer uses the
    /// managed calling convention, which matches the C ABI for static methods
    /// with primitive and pointer arguments.
    pub fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let key = MethodKey::new(MethodLookup::ByTypeName, assembly, type_name, method);
        self.cached_method(key, || {
            let full_name = wide(&format!("{}, {}", type_name, assembly));
            let name = wide(method);
            let pointer = unsafe { (self.loader()?.get_method)(full_name.as_ptr(), name.as_ptr()) };
            if pointer.is_null() {
                return Err(Error::NotFound(format!(
                    "method {}::{} (is it a unique static method?)",
                    type_name, method
                )));
            }
            Ok(pointer)
        })
    }

    /// Like [`method_pointer`](Self::method_pointer), but finds the type by
    /// iterating `AppDomain.CurrentDomain.GetAssemblies()` instead of
    /// `Type.GetType`. This resolves the type from whichever
    /// `AssemblyLoadContext` actually loaded the assembly (e.g. a game host's
    /// ALC), rather than the default ALC where the helper assembly lives.
    pub fn method_pointer_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let key = MethodKey::new(MethodLookup::FromLoaded, assembly, type_name, method);
        self.cached_method(key, || {
            let type_name_w = wide(type_name);
            let method_w = wide(method);
            let asm_w = wide(assembly);
            let pointer = unsafe {
                (self.loader()?.get_method_from_loaded)(
                    type_name_w.as_ptr(),
                    method_w.as_ptr(),
                    asm_w.as_ptr(),
                )
            };
            if pointer.is_null() {
                return Err(Error::NotFound(format!(
                    "method {}::{} in loaded assembly \"{}\"",
                    type_name, method, assembly
                )));
            }
            Ok(pointer)
        })
    }

    /// Like [`method_pointer_from_loaded`](Self::method_pointer_from_loaded)
    /// but matches by parameter count, so it works with overloaded methods.
    /// Generic method definitions are skipped. `first_param`, a type full name
    /// such as `"System.String"`, also requires the first parameter's type.
    pub fn find_method_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        first_param: Option<&str>,
    ) -> Result<*const c_void> {
        let key = MethodKey {
            first_param: first_param.map(str::to_string),
            ..MethodKey::new(
                MethodLookup::ByArity { param_count },
                assembly,
                type_name,
                method,
            )
        };
        self.cached_method(key, || {
            let type_name_w = wide(type_name);
            let method_w = wide(method);
            let asm_w = wide(assembly);
            let first_param_w = first_param.map(wide);
            let pointer = unsafe {
                (self.loader()?.find_method_from_loaded)(
                    type_name_w.as_ptr(),
                    method_w.as_ptr(),
                    asm_w.as_ptr(),
                    param_count,
                    first_param_w
                        .as_ref()
                        .map_or(std::ptr::null(), |w| w.as_ptr()),
                )
            };
            if pointer.is_null() {
                let first = first_param.map_or(String::new(), |p| format!(", first {p}"));
                return Err(Error::NotFound(format!(
                    "method {}::{}({} params{}) in loaded assembly \"{}\"",
                    type_name, method, param_count, first, assembly
                )));
            }
            Ok(pointer)
        })
    }

    /// The entry point cached under `key`, or `lookup`'s result, cached when
    /// it succeeds. The lock isn't held during `lookup`, which runs managed
    /// code; two threads may both look up a new key, with the same result.
    fn cached_method(
        &self,
        key: MethodKey,
        lookup: impl FnOnce() -> Result<*const c_void>,
    ) -> Result<*const c_void> {
        let methods = || self.methods.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&pointer) = methods().get(&key) {
            return Ok(pointer as *const c_void);
        }
        let pointer = lookup()?;
        methods().insert(key, pointer as usize);
        Ok(pointer)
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

    /// Calls the managed method at `ptr` with up to six integer arguments
    /// through the loader's `InvokeI64` helper, which enters managed code with a
    /// proper GC transition (attaching an unknown thread) and catches a managed
    /// exception as [`Error::Managed`]. Must not run on a thread already in
    /// cooperative mode (inside managed code).
    pub fn invoke(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        self.invoke_integers(|loader| loader.invoke_i64, ptr, args)
    }

    /// Like [`invoke`](Self::invoke) but returns `f64` for floating-point
    /// return values.
    pub fn invoke_float(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        self.invoke_integers(|loader| loader.invoke_f64, ptr, args)
    }

    /// Calls `ptr` with up to six integer/pointer args, catching any managed
    /// exception the call throws and returning it as [`Error::Managed`] instead
    /// of letting it unwind into native code and abort the process. The invoke
    /// path is chosen by the calling thread's GC mode (the
    /// [`is_cooperative`](crate::gc_mode::is_cooperative) flag):
    ///
    /// - **Preemptive** (the common case: a native thread, or a per-frame pump
    ///   reached through a P/Invoke): go through the `[UnmanagedCallersOnly]`
    ///   [`invoke`](Self::invoke) helper, which makes the GC transition, catches
    ///   the exception, and leaves the thread preemptive on return. Crucially it
    ///   does **not** poison the thread into cooperative mode — a direct call
    ///   would, and then a later UCO call on the same thread (e.g. a
    ///   [`Binding`](crate::Binding)) would fatal-error ("cannot call an
    ///   UnmanagedCallersOnly method from managed code").
    /// - **Cooperative** (already inside managed code, e.g. a hao hook callback):
    ///   the UCO helper cannot be re-entered, so go direct through the
    ///   `CoopInvokeI64` twin, whose managed `try`/`catch` still turns a throw
    ///   into the error. Warm it first with
    ///   [`warm_try_call`](Self::warm_try_call); unwarmed, it falls back to an
    ///   uncaught direct call (the legacy behaviour).
    ///
    /// Keying this off the same flag as `Binding`'s `call*` keeps every managed
    /// call on a given thread on one path, so direct and UCO calls never mix —
    /// the mix is what fatal-errors.
    pub fn try_call(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        if !crate::gc_mode::is_cooperative() {
            return self.invoke(ptr, args);
        }
        match self.coop_invoke_i64.get() {
            Some(&entry) => {
                let helper = unsafe { std::mem::transmute::<usize, InvokeIntegers<u64>>(entry) };
                let [a, b, c, d, e, f] = invoke_slots(args)?;
                let mut result = 0u64;
                check_invoke(unsafe { helper(ptr, a, b, c, d, e, f, &mut result) })?;
                Ok(result)
            }
            None => Ok(unsafe { crate::jit::call_native(ptr, args) }?),
        }
    }

    /// As [`try_call`](Self::try_call), for a `double` return (`invoke_float`
    /// when preemptive, the `CoopInvokeF64` twin when cooperative).
    pub fn try_call_float(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        if !crate::gc_mode::is_cooperative() {
            return self.invoke_float(ptr, args);
        }
        match self.coop_invoke_f64.get() {
            Some(&entry) => {
                let helper = unsafe { std::mem::transmute::<usize, InvokeIntegers<f64>>(entry) };
                let [a, b, c, d, e, f] = invoke_slots(args)?;
                let mut result = 0f64;
                check_invoke(unsafe { helper(ptr, a, b, c, d, e, f, &mut result) })?;
                Ok(result)
            }
            None => Ok(unsafe { crate::jit::call_native_float(ptr, args) }?),
        }
    }

    /// JIT-compiles and caches the `CoopInvoke{I64,F64}` helpers so
    /// [`try_call`](Self::try_call)/[`try_call_float`](Self::try_call_float) can
    /// use them from a cooperative-mode thread. Resolution goes through the
    /// `[UnmanagedCallersOnly]` loader helpers, so this MUST be called off such a
    /// thread (e.g. at init, like [`warm_enumerate`](Self::warm_enumerate)).
    /// Idempotent.
    pub fn warm_try_call(&self) -> Result<()> {
        if self.coop_invoke_i64.get().is_none() {
            let ptr = self.method_pointer(LOADER, "Hao.Loader", "CoopInvokeI64")? as usize;
            let _ = self.coop_invoke_i64.set(ptr);
        }
        if self.coop_invoke_f64.get().is_none() {
            let ptr = self.method_pointer(LOADER, "Hao.Loader", "CoopInvokeF64")? as usize;
            let _ = self.coop_invoke_f64.set(ptr);
        }
        Ok(())
    }

    /// As [`invoke`](Self::invoke), for a method returning `float`.
    pub fn invoke_f32(&self, ptr: usize, args: &[u64]) -> Result<f32> {
        self.invoke_integers(|loader| loader.invoke_f32, ptr, args)
    }

    /// As [`invoke`](Self::invoke), for a method returning a 4×`float` struct.
    pub fn invoke_f32x4(&self, ptr: usize, args: &[u64]) -> Result<[f32; 4]> {
        self.invoke_integers(|loader| loader.invoke_f32x4, ptr, args)
    }

    /// Calls the parameterless instance method at `ptr` on `this`, returning a
    /// `Vector2`.
    pub fn invoke_vector2(&self, ptr: usize, this: u64) -> Result<Vector2> {
        let helper = self.loader()?.invoke_f32x2;
        let mut result = Vector2::default();
        check_invoke(unsafe { helper(ptr, this, &mut result) })?;
        Ok(result)
    }

    /// Calls the parameterless instance method at `ptr` on `this`, returning a
    /// `Vector3`.
    pub fn invoke_vector3(&self, ptr: usize, this: u64) -> Result<Vector3> {
        let helper = self.loader()?.invoke_f32x3;
        let mut result = Vector3::default();
        check_invoke(unsafe { helper(ptr, this, &mut result) })?;
        Ok(result)
    }

    /// Calls the instance method at `ptr` on `this` with one `float`.
    pub fn invoke_with_f32(&self, ptr: usize, this: u64, value: f32) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32;
        check_invoke(unsafe { helper(ptr, this, value) })
    }

    /// Calls the instance method at `ptr` on `this` with one `double`.
    pub fn invoke_with_f64(&self, ptr: usize, this: u64, value: f64) -> Result<()> {
        let helper = self.loader()?.invoke_with_f64;
        check_invoke(unsafe { helper(ptr, this, value) })
    }

    /// Calls the instance method at `ptr` on `this` with one `Vector2`.
    pub fn invoke_with_vector2(&self, ptr: usize, this: u64, value: Vector2) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32x2;
        check_invoke(unsafe { helper(ptr, this, &value) })
    }

    /// Calls the instance method at `ptr` on `this` with one `Vector3`.
    pub fn invoke_with_vector3(&self, ptr: usize, this: u64, value: Vector3) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32x3;
        check_invoke(unsafe { helper(ptr, this, &value) })
    }

    /// Calls `ptr` with up to six integer slots through the integer-argument
    /// helper `select` picks, returning what it wrote.
    fn invoke_integers<R: Default>(
        &self,
        select: impl FnOnce(&Loader) -> InvokeIntegers<R>,
        ptr: usize,
        args: &[u64],
    ) -> Result<R> {
        let [a, b, c, d, e, f] = invoke_slots(args)?;
        let helper = select(self.loader()?);
        let mut result = R::default();
        check_invoke(unsafe { helper(ptr, a, b, c, d, e, f, &mut result) })?;
        Ok(result)
    }

    /// Requests a no-GC region for the next `budget` bytes of managed
    /// allocation.  Returns `true` if the runtime agreed to suppress GC.
    /// Safe to call from any thread — the managed wrapper catches exceptions.
    pub fn suppress_gc(&self, budget: i64) -> Result<bool> {
        let loader = self.loader()?;
        Ok(unsafe { (loader.suppress_gc)(budget) } != 0)
    }

    /// Ends a no-GC region previously started by [`suppress_gc`](Self::suppress_gc).
    /// No-op if no region is active (the managed wrapper catches the exception).
    pub fn resume_gc(&self) -> Result<()> {
        let loader = self.loader()?;
        unsafe { (loader.resume_gc)() };
        Ok(())
    }

    /// JIT-compiles and caches `Hao.Loader::Enumerate` so [`enumerate`](Self::enumerate)
    /// can call it from a cooperative-mode thread. Resolution goes through the
    /// `[UnmanagedCallersOnly]` loader helpers, so this MUST be called off such a
    /// thread (e.g. at init). Idempotent.
    pub fn warm_enumerate(&self) -> Result<()> {
        if self.enumerate.get().is_some() {
            return Ok(());
        }
        let ptr = self.method_pointer(LOADER, "Hao.Loader", "Enumerate")? as usize;
        let _ = self.enumerate.set(ptr);
        Ok(())
    }

    /// Materializes any managed `IEnumerable` into the addresses of its elements,
    /// by calling the `Hao.Loader::Enumerate` helper (a JIT-compiled `foreach`)
    /// and reading the resulting `object[]`.
    ///
    /// Call [`warm_enumerate`](Self::warm_enumerate) once off a cooperative-mode
    /// thread first. On a cooperative-mode thread the array is read with no
    /// safepoint in between, so the GC can't move it; any other thread enters
    /// the helper with a GC transition and reads the array straight after.
    pub fn enumerate(&self, obj: usize) -> Result<Vec<usize>> {
        if obj == 0 {
            return Ok(Vec::new());
        }
        let ptr = *self.enumerate.get().ok_or_else(|| {
            Error::Other("Enumerate not warmed; call warm_enumerate() off the game thread".into())
        })?;
        let array = if crate::gc_mode::is_cooperative() {
            let func: Enumerate = unsafe { std::mem::transmute::<usize, Enumerate>(ptr) };
            unsafe { func(obj) }
        } else {
            self.invoke(ptr, &[obj as u64])? as usize
        };
        if array == 0 {
            return Ok(Vec::new());
        }
        // object[] layout: [MethodTable:8][length:i32 @ +8][pad][elements @ +16].
        let len = unsafe { std::ptr::read((array + 8) as *const i32) };
        if len <= 0 {
            return Ok(Vec::new());
        }
        let len = len as usize;
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(unsafe { std::ptr::read((array + 16 + i * 8) as *const usize) });
        }
        Ok(out)
    }

    /// Allocates a managed `System.String` from `value` and returns its raw
    /// object address. Resolves and caches the `Hao.Loader::AllocString` helper
    /// on first use (JIT-compiled via `method_pointer`, like `Enumerate`).
    ///
    /// The returned address is a live GC pointer with the same contract as
    /// [`enumerate`](Self::enumerate): valid until the next managed allocation or
    /// collection may move it.
    pub fn alloc_string(&self, value: &str) -> Result<usize> {
        let ptr = match self.alloc_string.get() {
            Some(ptr) => *ptr,
            None => {
                let ptr = self.method_pointer(LOADER, "Hao.Loader", "AllocString")? as usize;
                let _ = self.alloc_string.set(ptr);
                ptr
            }
        };
        // `AllocString` reads the buffer with `Marshal.PtrToStringAuto`, so it
        // must be encoded the same way as the loader's other string arguments.
        let buffer = wide(value);
        let object = if crate::gc_mode::is_cooperative() {
            let func: AllocString = unsafe { std::mem::transmute::<usize, AllocString>(ptr) };
            unsafe { func(buffer.as_ptr() as usize) }
        } else {
            // It allocates, so a thread outside managed code must enter it with
            // a GC transition.
            self.invoke(ptr, &[buffer.as_ptr() as u64])? as usize
        };
        if object == 0 {
            return Err(Error::Other(format!(
                "could not allocate a managed string for {value:?}"
            )));
        }
        Ok(object)
    }

    /// Reads a managed `System.String` at `addr` into a Rust [`String`], or
    /// `None` for the null reference. `addr` must be a live `System.String`.
    ///
    /// The CoreCLR string layout on 64-bit is `[MethodTable:8][length:i32 @ +8]
    /// [chars:u16... @ +12]`.
    pub fn read_string(&self, addr: usize) -> Option<String> {
        if addr == 0 {
            return None;
        }
        let len = unsafe { std::ptr::read((addr + 8) as *const i32) };
        if len < 0 {
            return None;
        }
        let len = len as usize;
        let chars = (addr + 12) as *const u16;
        let slice = unsafe { std::slice::from_raw_parts(chars, len) };
        Some(String::from_utf16_lossy(slice))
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

const LOADER: &str = "Hao.Loader";

/// Fails with [`Error::Other`] when the calling thread is marked as inside
/// managed code (cooperative GC mode, in a raw detour), where `operation` — which enters managed
/// code through an `[UnmanagedCallersOnly]` entry point — would abort the
/// process instead.
fn outside_managed_code(operation: &str) -> Result<()> {
    if crate::gc_mode::is_cooperative() {
        return Err(Error::Other(format!(
            "{operation} is not possible inside a raw detour (the thread is already in \
             managed code); resolve bindings beforehand with Runtime::resolve_all"
        )));
    }
    Ok(())
}

/// The status an `Invoke*` helper returned: 0, or the `HResult` of the managed
/// exception the call threw.
fn check_invoke(status: i32) -> Result<()> {
    match status {
        0 => Ok(()),
        code => Err(Error::Managed(format!(
            "the invoked method threw (HResult {:#010x})",
            code as u32
        ))),
    }
}

/// The six argument slots of the `Hao.Loader` invoke helpers: `args`, padded
/// with zeros. More than six is [`Error::TooManyArguments`] rather than a call
/// with the extra arguments silently dropped.
fn invoke_slots(args: &[u64]) -> Result<[u64; 6]> {
    if args.len() > 6 {
        return Err(Error::TooManyArguments {
            given: args.len(),
            max: 6,
        });
    }
    let mut slots = [0; 6];
    slots[..args.len()].copy_from_slice(args);
    Ok(slots)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoke_slots_pad_and_reject_extra_arguments() {
        assert_eq!(invoke_slots(&[1, 2]).unwrap(), [1, 2, 0, 0, 0, 0]);
        assert_eq!(invoke_slots(&[1; 6]).unwrap(), [1; 6]);
        assert!(matches!(
            invoke_slots(&[1; 7]),
            Err(Error::TooManyArguments { given: 7, max: 6 })
        ));
    }
}
