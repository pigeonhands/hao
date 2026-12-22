//! Hosting Mono through its embedding API.

use std::{
    collections::HashMap,
    ffi::{c_char, c_int, c_void},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use hao::dotnet::signature::PrimitiveType;
use native::Library;

use crate::error::{cstring, Error, Result};
use crate::invoke::{pack_args, InvokeArg};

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
    // Boxed: the symbol table is large, and `Runtime`'s backend enum would
    // otherwise carry it inline next to the small CoreCLR variant.
    api: Box<Api>,
    domain: Ptr,
    images: Mutex<HashMap<String, usize>>,
    enum_methods: OnceLock<EnumMethods>,
}

// Mono is thread safe once threads are attached, which every call does.
unsafe impl Send for Mono {}
unsafe impl Sync for Mono {}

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
/// # Safety
/// `domain` is a live domain of the runtime `api` was resolved from.
unsafe fn attach_to_domain(api: &Api, domain: Ptr) {
    if unsafe { (api.domain_get)() } != domain {
        unsafe { (api.thread_attach)(domain) };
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

    /// The Mono library the process has already loaded — `options.library`, or
    /// else any of the usual Mono library names — without loading one.
    fn find_loaded(options: &MonoOptions) -> Result<(Library, Api)> {
        let library = match &options.library {
            Some(path) => {
                Library::loaded(path).map_err(|e| Error::Library(path.display().to_string(), e))?
            }
            None => LOADED_LIBRARY_NAMES
                .iter()
                .find_map(|name| Library::loaded(name).ok())
                .ok_or_else(|| {
                    Error::NotFound(
                        "a loaded Mono runtime library (set MonoOptions::library)".into(),
                    )
                })?,
        };
        Self::resolve_api(library)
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
        };
        Ok((library, api))
    }

    /// Attaches to a Mono runtime already running in this process, for a mod
    /// loaded into a Unity Mono game. `options.library` names the game's own
    /// Mono (e.g. `MonoBleedingEdge/.../libmonobdwgc-2.0.so`); without it the
    /// usual Mono library names are tried. Only an already-loaded library is
    /// used: attaching never loads a Mono, so it fails when none is running.
    pub fn attach(options: &MonoOptions) -> Result<Self> {
        let (library, api) = Self::find_loaded(options)?;
        let domain = unsafe { (api.get_root_domain)() };
        if domain.is_null() {
            return Err(Error::Other(
                "no Mono runtime is running in this process".into(),
            ));
        }
        unsafe { attach_to_domain(&api, domain) };
        Ok(Self {
            _library: library,
            api: Box::new(api),
            domain,
            images: Mutex::new(HashMap::new()),
            enum_methods: OnceLock::new(),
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
            _library: library,
            api: Box::new(api),
            domain,
            images: Mutex::new(HashMap::new()),
            enum_methods: OnceLock::new(),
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
            unsafe { attach_to_domain(&self.api, self.domain) };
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

    /// The `MonoImage*` of a loaded assembly. Checks the registration cache
    /// first, then falls back to `mono_image_loaded`, which finds an assembly
    /// the host process already loaded (e.g. a Unity game's `Assembly-CSharp`)
    /// without needing its path. A found image is cached for next time.
    fn image(&self, assembly: &str) -> Result<Ptr> {
        if let Some(&image) = self
            .images
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(assembly)
        {
            return Ok(image as Ptr);
        }
        let c_name = cstring(assembly)?;
        let image = unsafe { (self.api.image_loaded)(c_name.as_ptr()) };
        if image.is_null() {
            return Err(Error::NotFound(format!("loaded assembly {}", assembly)));
        }
        self.images
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(assembly.to_owned(), image as usize);
        Ok(image as Ptr)
    }

    /// The byte offset of instance field `field` within objects of
    /// `type_name` (in a loaded `assembly`), via `mono_class_get_field_from_name`
    /// + `mono_field_get_offset`. Read/write the field at `object_address + offset`.
    pub fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let (namespace, name) = type_name.rsplit_once('.').unwrap_or(("", type_name));
        let (namespace, name, field_c) = (cstring(namespace)?, cstring(name)?, cstring(field)?);
        unsafe {
            let class = (self.api.class_from_name)(image, namespace.as_ptr(), name.as_ptr());
            if class.is_null() {
                return Err(Error::NotFound(format!(
                    "type {} in {}",
                    type_name, assembly
                )));
            }
            let field_ptr = (self.api.class_get_field_from_name)(class, field_c.as_ptr());
            if field_ptr.is_null() {
                return Err(Error::NotFound(format!("field {}::{}", type_name, field)));
            }
            Ok((self.api.field_get_offset)(field_ptr) as usize)
        }
    }

    /// Resolves `type_name::method` to a `MonoMethod*`, matching any arity.
    fn resolve_method(&self, assembly: &str, type_name: &str, method: &str) -> Result<Ptr> {
        self.resolve_method_arity(assembly, type_name, method, -1)
    }

    /// Resolves `type_name::method` to a `MonoMethod*`, matching the overload
    /// with `params` parameters (`-1` matches any arity).
    fn resolve_method_arity(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        params: c_int,
    ) -> Result<Ptr> {
        let class = self.class(assembly, type_name)?;
        let method_name = cstring(method)?;
        let method_ptr =
            unsafe { (self.api.class_get_method_from_name)(class, method_name.as_ptr(), params) };
        if method_ptr.is_null() {
            return Err(Error::NotFound(format!("method {}::{}", type_name, method)));
        }
        Ok(method_ptr)
    }

    /// The `MonoClass*` of `type_name` (`namespace.name`) in a loaded assembly.
    fn class(&self, assembly: &str, type_name: &str) -> Result<Ptr> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let (namespace, name) = type_name.rsplit_once('.').unwrap_or(("", type_name));
        let (namespace, name) = (cstring(namespace)?, cstring(name)?);
        let class = unsafe { (self.api.class_from_name)(image, namespace.as_ptr(), name.as_ptr()) };
        if class.is_null() {
            return Err(Error::NotFound(format!(
                "type {} in {}",
                type_name, assembly
            )));
        }
        Ok(class)
    }

    /// The full type names of a `MonoMethod*`'s parameters, in order, as
    /// `mono_type_get_name` spells them (e.g. `UnityEngine.Texture`,
    /// `System.Int32`).
    fn param_type_names(&self, method: Ptr) -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let sig = (self.api.method_signature)(method);
            if sig.is_null() {
                return out;
            }
            // `iter` must start null; Mono advances it and returns null when done.
            let mut iter: Ptr = std::ptr::null_mut();
            loop {
                let ty = (self.api.signature_get_params)(sig, &mut iter);
                if ty.is_null() {
                    break;
                }
                // mono_type_get_name allocates; the caller frees with mono_free.
                let name = (self.api.type_get_name)(ty);
                out.push(cstr(name));
                if !name.is_null() {
                    (self.api.free)(name.cast());
                }
            }
        }
        out
    }

    /// Resolves the overload of `type_name::method` that takes `param_count`
    /// parameters whose leading types are `leading` (full names such as
    /// `"UnityEngine.Texture"`; C# aliases like `int` are accepted). With
    /// `leading.len() == param_count` this is an exact signature match, which
    /// tells apart overloads that differ in any parameter, e.g.
    /// `Graphics.Blit(Texture, RenderTexture)` and `Blit(Texture, Material)`.
    fn resolve_method_typed(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<Ptr> {
        let class = self.class(assembly, type_name)?;
        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let candidate = unsafe { (self.api.class_get_methods)(class, &mut iter) };
            if candidate.is_null() {
                break;
            }
            if cstr(unsafe { (self.api.method_get_name)(candidate) }) != method {
                continue;
            }
            let sig = unsafe { (self.api.method_signature)(candidate) };
            if sig.is_null()
                || unsafe { (self.api.signature_get_param_count)(sig) } as c_int != param_count
            {
                continue;
            }
            if params_match(&self.param_type_names(candidate), leading) {
                return Ok(candidate);
            }
        }
        Err(Error::NotFound(format!(
            "method {}::{}({})",
            type_name,
            method,
            leading.join(", ")
        )))
    }

    /// The `MonoMethod*` of `type_name::method` with `param_count` parameters,
    /// whose leading parameter types are `leading` (empty matches by count
    /// alone). For [`invoke`](Self::invoke).
    pub fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<usize> {
        let method_ptr = if leading.is_empty() {
            self.resolve_method_arity(assembly, type_name, method, param_count)?
        } else {
            self.resolve_method_typed(assembly, type_name, method, param_count, leading)?
        };
        Ok(method_ptr as usize)
    }

    /// The `MonoMethod*` named `method` with `param_count` parameters on
    /// `obj`'s runtime class, or the nearest base class that declares it. The
    /// runtime class is fully instantiated, so this reaches methods of generic
    /// types (`AssetOrDirectReference<Sprite>.WaitForCompletion`) that a lookup
    /// by type name can't name.
    pub fn object_method(&self, obj: usize, method: &str, param_count: c_int) -> Result<usize> {
        self.attach_thread();
        if obj == 0 {
            return Err(Error::Memory("object_method on null".into()));
        }
        let method_name = cstring(method)?;
        let mut class = unsafe { (self.api.object_get_class)(obj as Ptr) };
        while !class.is_null() {
            let found = unsafe {
                (self.api.class_get_method_from_name)(class, method_name.as_ptr(), param_count)
            };
            if !found.is_null() {
                return Ok(found as usize);
            }
            class = unsafe { (self.api.class_get_parent)(class) };
        }
        Err(Error::NotFound(format!(
            "method {}({} params) on the object's class",
            method, param_count
        )))
    }

    /// Calls `method` (a `MonoMethod*`) on `this` (0 for a static method)
    /// through `mono_runtime_invoke`. Returns the returned object's address:
    /// a reference as is, a value type boxed (read it through
    /// [`unbox`](Self::unbox)), 0 for `void` or `null`. A managed exception
    /// becomes [`Error::Managed`].
    pub fn invoke(&self, method: usize, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        self.attach_thread();
        if method == 0 {
            return Err(Error::Memory("invoke of a null method".into()));
        }
        let mut slots = Vec::new();
        let mut argv = pack_args(args, &mut slots);
        let argv_ptr = if argv.is_empty() {
            std::ptr::null_mut()
        } else {
            argv.as_mut_ptr()
        };
        let mut exc: Ptr = std::ptr::null_mut();
        let result =
            unsafe { (self.api.runtime_invoke)(method as Ptr, this as Ptr, argv_ptr, &mut exc) };
        if !exc.is_null() {
            return Err(self.thrown(exc));
        }
        Ok(result as usize)
    }

    /// A thrown exception as an [`Error::Managed`]: its class's full name and
    /// its `Message`, each left empty where it can't be read.
    fn thrown(&self, exception: Ptr) -> Error {
        let class = unsafe { (self.api.object_get_class)(exception) };
        let type_name = if class.is_null() {
            String::new()
        } else {
            let namespace = cstr(unsafe { (self.api.class_get_namespace)(class) });
            let name = cstr(unsafe { (self.api.class_get_name)(class) });
            if namespace.is_empty() {
                name
            } else {
                format!("{namespace}.{name}")
            }
        };
        let message = self
            .object_method(exception as usize, "get_Message", 0)
            .ok()
            .and_then(|getter| {
                let mut inner: Ptr = std::ptr::null_mut();
                let text = unsafe {
                    (self.api.runtime_invoke)(
                        getter as Ptr,
                        exception,
                        std::ptr::null_mut(),
                        &mut inner,
                    )
                };
                if text.is_null() || !inner.is_null() {
                    return None;
                }
                // `get_Message` returned a live `System.String`.
                unsafe { crate::memory::read_managed_string(text as usize, crate::Backend::Mono) }
                    .ok()
            })
            .unwrap_or_default();
        Error::Managed { type_name, message }
    }

    /// The address of a boxed value's data (`mono_object_unbox`).
    pub fn unbox(&self, boxed: usize) -> Result<usize> {
        if boxed == 0 {
            return Err(Error::Memory("unbox of null".into()));
        }
        Ok(unsafe { (self.api.object_unbox)(boxed as Ptr) } as usize)
    }

    /// Allocates a zeroed instance of `type_name` (`mono_object_new`) without
    /// running a constructor; invoke a `.ctor` on it next.
    pub fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        let class = self.class(assembly, type_name)?;
        let obj = unsafe { (self.api.object_new)(self.domain, class) };
        if obj.is_null() {
            return Err(Error::Other(format!("could not allocate {}", type_name)));
        }
        Ok(obj as usize)
    }

    /// Like [`find_method`](Self::find_method), but picks the overload by
    /// parameter types too (see [`resolve_method_typed`](Self::resolve_method_typed)).
    pub fn find_method_typed(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<*const c_void> {
        let method_ptr =
            self.resolve_method_typed(assembly, type_name, method, param_count, leading)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}({})",
                type_name,
                method,
                leading.join(", ")
            )));
        }
        Ok(code)
    }

    pub fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method(assembly, type_name, method)?;
        let thunk = unsafe { (self.api.method_get_unmanaged_thunk)(method_ptr) };
        if thunk.is_null() {
            return Err(Error::Other(format!(
                "no unmanaged thunk for {}::{}",
                type_name, method
            )));
        }
        Ok(thunk)
    }

    /// The method's JIT-compiled native code, callable with the managed calling
    /// convention and with no trailing exception argument. Mono can do this for
    /// any static method, so there is no `[UnmanagedCallersOnly]` requirement.
    pub fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method(assembly, type_name, method)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}",
                type_name, method
            )));
        }
        Ok(code)
    }

    /// Like [`method_pointer`](Self::method_pointer) but selects the overload
    /// with `param_count` parameters, so it works with overloaded methods.
    /// `mono_class_get_method_from_name` matches on name and arity natively.
    pub fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method_arity(assembly, type_name, method, param_count)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}({} params)",
                type_name, method, param_count
            )));
        }
        Ok(code)
    }

    /// Resolves a well-known corlib method to a native-callable pointer, using
    /// Mono's own corlib image (`mono_get_corlib`) rather than a loaded
    /// assembly. The type is `namespace.name`, the overload is picked by
    /// `arity` (`-1` matches any).
    #[cfg(feature = "hao")]
    pub fn corlib_method_pointer(
        &self,
        namespace: &str,
        name: &str,
        method: &str,
        arity: c_int,
    ) -> Result<*const c_void> {
        self.attach_thread();
        let corlib = unsafe { (self.api.get_corlib)() };
        if corlib.is_null() {
            return Err(Error::Other("mono_get_corlib returned null".into()));
        }
        let (namespace_c, name_c, method_c) =
            (cstring(namespace)?, cstring(name)?, cstring(method)?);
        unsafe {
            let class = (self.api.class_from_name)(corlib, namespace_c.as_ptr(), name_c.as_ptr());
            if class.is_null() {
                return Err(Error::NotFound(format!(
                    "corlib type {}.{}",
                    namespace, name
                )));
            }
            let method_ptr = (self.api.class_get_method_from_name)(class, method_c.as_ptr(), arity);
            if method_ptr.is_null() {
                return Err(Error::NotFound(format!(
                    "corlib method {}.{}::{}",
                    namespace, name, method
                )));
            }
            let code = (self.api.compile_method)(method_ptr);
            if code.is_null() {
                return Err(Error::Other(format!(
                    "could not compile corlib {}::{}",
                    name, method
                )));
            }
            Ok(code)
        }
    }

    /// Returns the full names (`namespace.name`, or bare `name` when the type
    /// has no namespace) of every type in a loaded assembly, by walking the
    /// `TypeDef` metadata table.
    pub fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let rows = unsafe { (self.api.image_get_table_rows)(image, MONO_TABLE_TYPEDEF) };
        let mut out = Vec::new();
        // Row 1 is the compiler-synthesised `<Module>` type; real types start at 2.
        for row in 2..=rows.max(0) as u32 {
            let class = unsafe { (self.api.class_get)(image, MONO_TOKEN_TYPE_DEF | row) };
            if class.is_null() {
                continue;
            }
            let namespace = cstr(unsafe { (self.api.class_get_namespace)(class) });
            let name = cstr(unsafe { (self.api.class_get_name)(class) });
            out.push(if namespace.is_empty() {
                name
            } else {
                format!("{}.{}", namespace, name)
            });
        }
        Ok(out)
    }

    /// Returns the names of every method declared on a type in a loaded
    /// assembly, by iterating the class with `mono_class_get_methods`.
    pub fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let (namespace, name) = type_name.rsplit_once('.').unwrap_or(("", type_name));
        let (namespace_c, name_c) = (cstring(namespace)?, cstring(name)?);
        let class =
            unsafe { (self.api.class_from_name)(image, namespace_c.as_ptr(), name_c.as_ptr()) };
        if class.is_null() {
            return Err(Error::NotFound(format!(
                "type {} in {}",
                type_name, assembly
            )));
        }
        let mut out = Vec::new();
        // `iter` must start null; Mono advances it and returns null when done.
        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let method = unsafe { (self.api.class_get_methods)(class, &mut iter) };
            if method.is_null() {
                break;
            }
            out.push(cstr(unsafe { (self.api.method_get_name)(method) }));
        }
        Ok(out)
    }

    /// Resolves and caches the three `System.Collections` enumerator methods
    /// (`IEnumerable::GetEnumerator`, `IEnumerator::MoveNext`,
    /// `IEnumerator::get_Current`) from Mono's corlib, so `enumerate` does no
    /// per-call lookups. Idempotent.
    fn enum_methods(&self) -> Result<&EnumMethods> {
        if let Some(methods) = self.enum_methods.get() {
            return Ok(methods);
        }
        self.attach_thread();
        let corlib = unsafe { (self.api.get_corlib)() };
        if corlib.is_null() {
            return Err(Error::Other("mono_get_corlib returned null".into()));
        }
        let resolve = |ns: &str, ty: &str, m: &str| -> Result<usize> {
            let (ns_c, ty_c, m_c) = (cstring(ns)?, cstring(ty)?, cstring(m)?);
            unsafe {
                let class = (self.api.class_from_name)(corlib, ns_c.as_ptr(), ty_c.as_ptr());
                if class.is_null() {
                    return Err(Error::NotFound(format!("corlib type {}.{}", ns, ty)));
                }
                let method = (self.api.class_get_method_from_name)(class, m_c.as_ptr(), 0);
                if method.is_null() {
                    return Err(Error::NotFound(format!(
                        "corlib method {}.{}::{}",
                        ns, ty, m
                    )));
                }
                Ok(method as usize)
            }
        };
        let methods = EnumMethods {
            get_enumerator: resolve("System.Collections", "IEnumerable", "GetEnumerator")?,
            move_next: resolve("System.Collections", "IEnumerator", "MoveNext")?,
            get_current: resolve("System.Collections", "IEnumerator", "get_Current")?,
        };
        Ok(self.enum_methods.get_or_init(|| methods))
    }

    /// Invokes `method` virtually on `target`: resolves the concrete override
    /// with `mono_object_get_virtual_method`, then `mono_runtime_invoke` with no
    /// arguments. Returns `None` if the method can't be resolved or the call
    /// threw a managed exception; otherwise the (possibly null) returned object.
    ///
    /// # Safety
    /// `target` must be a live `MonoObject*` and `method` a `MonoMethod*`
    /// applicable to it. Each call is a GC safepoint.
    unsafe fn invoke_virtual(&self, target: Ptr, method: Ptr) -> Option<Ptr> {
        let concrete = (self.api.object_get_virtual_method)(target, method);
        if concrete.is_null() {
            return None;
        }
        let mut exc: Ptr = std::ptr::null_mut();
        let result = (self.api.runtime_invoke)(concrete, target, std::ptr::null_mut(), &mut exc);
        if exc.is_null() {
            Some(result)
        } else {
            None
        }
    }

    /// Resolves and caches the enumerator methods so [`enumerate`](Self::enumerate)
    /// does no corlib lookups per call. `enumerate` resolves them lazily too, so
    /// this is only an optimisation and is always safe to skip.
    pub fn warm_enumerate(&self) -> Result<()> {
        self.enum_methods()?;
        Ok(())
    }

    /// Materializes any managed `IEnumerable` into the addresses of its
    /// elements, by driving the enumerator through the embedding API:
    /// `GetEnumerator`, then `MoveNext`/`get_Current` until `MoveNext` is false.
    ///
    /// Each element address is a live `MonoObject*`. Unlike CoreCLR's one-shot
    /// `object[]` read, Mono's SGen is a moving collector and every
    /// `mono_runtime_invoke` here is a GC safepoint, so a returned address is
    /// only valid until the next GC — the same raw-pointer contract as the rest
    /// of this Mono backend. Read or pin what you need before iterating further.
    pub fn enumerate(&self, obj: usize) -> Result<Vec<usize>> {
        self.attach_thread();
        if obj == 0 {
            return Ok(Vec::new());
        }
        let methods = self.enum_methods()?;
        let target = obj as Ptr;
        // GetEnumerator -> the enumerator object (boxed when it is a struct).
        let enumerator = match unsafe { self.invoke_virtual(target, methods.get_enumerator as Ptr) }
        {
            Some(e) if !e.is_null() => e,
            _ => return Ok(Vec::new()),
        };
        let mut out = Vec::new();
        loop {
            // MoveNext -> a boxed bool; unbox and read the byte.
            let moved = match unsafe { self.invoke_virtual(enumerator, methods.move_next as Ptr) } {
                Some(m) if !m.is_null() => m,
                _ => break,
            };
            let unboxed = unsafe { (self.api.object_unbox)(moved) };
            if unboxed.is_null() || unsafe { std::ptr::read(unboxed as *const u8) } == 0 {
                break;
            }
            // get_Current -> the element (a reference type, returned directly).
            match unsafe { self.invoke_virtual(enumerator, methods.get_current as Ptr) } {
                Some(current) => out.push(current as usize),
                None => break,
            }
        }
        Ok(out)
    }
}

/// The primitive a parameter type name spells: by its `System` name
/// (`System.Int32`) or its C# keyword (`int`, `nint`), and `intptr`/`uintptr`
/// for the native integers. `None` for any other name.
fn primitive_named(name: &str) -> Option<PrimitiveType> {
    match name {
        "intptr" => return Some(PrimitiveType::I),
        "uintptr" => return Some(PrimitiveType::U),
        _ => {}
    }
    match name.strip_prefix("System.") {
        Some(clr_name) => PrimitiveType::from_clr_name(clr_name)
            .filter(|primitive| primitive.clr_name() == Some(clr_name)),
        None => PrimitiveType::from_clr_name(name).filter(|primitive| primitive.keyword() == name),
    }
}

/// Whether two parameter type names name the same type: the same primitive
/// however each spells it (`int`, `System.Int32`), or else the same name.
fn same_type_name(a: &str, b: &str) -> bool {
    match (primitive_named(a), primitive_named(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a == b,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// Whether a method's parameter types (`actual`, as Mono names them) start
/// with `leading`, comparing through [`same_type_name`].
fn params_match(actual: &[String], leading: &[&str]) -> bool {
    leading.len() <= actual.len()
        && actual
            .iter()
            .zip(leading)
            .all(|(a, l)| same_type_name(a, l))
}

impl crate::backend::RuntimeBackend for Mono {
    fn backend(&self) -> crate::Backend {
        crate::Backend::Mono
    }

    fn attach_thread(&self) {
        Mono::attach_thread(self)
    }

    fn load_assembly(&self, path: &Path) -> Result<()> {
        Mono::load_assembly(self, path)
    }

    fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()> {
        Mono::load_assembly_bytes(self, name, bytes)
    }

    fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        Mono::function_pointer(self, assembly, type_name, method)
    }

    fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        Mono::method_pointer(self, assembly, type_name, method)
    }

    #[cfg(feature = "hao")]
    fn corlib_method_pointer(
        &self,
        namespace: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        Mono::corlib_method_pointer(self, namespace, type_name, method, param_count)
    }

    fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        Mono::find_method(self, assembly, type_name, method, param_count)
    }

    fn find_method_by_parameter_types(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void> {
        self.find_method_typed(
            assembly,
            type_name,
            method,
            param_count,
            leading_parameter_types,
        )
    }

    fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<usize> {
        Mono::method_handle(
            self,
            assembly,
            type_name,
            method,
            param_count,
            leading_parameter_types,
        )
    }

    fn object_method(&self, object: usize, method: &str, param_count: i32) -> Result<usize> {
        Mono::object_method(self, object, method, param_count)
    }

    fn invoke_method(&self, method: usize, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        self.invoke(method, this, args)
    }

    fn unbox(&self, boxed: usize) -> Result<usize> {
        Mono::unbox(self, boxed)
    }

    fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        Mono::new_object(self, assembly, type_name)
    }

    fn warm_enumerate(&self) -> Result<()> {
        Mono::warm_enumerate(self)
    }

    fn enumerate(&self, object: usize) -> Result<Vec<usize>> {
        Mono::enumerate(self, object)
    }

    fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        Mono::type_names(self, assembly)
    }

    fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        Mono::method_names(self, assembly, type_name)
    }

    fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        Mono::field_offset(self, assembly, type_name, field)
    }

    // The collector scans an attached thread's stack and registers
    // conservatively, so the address a direct call returns keeps its object
    // alive and in place until it is stored in a handle or copied.

    unsafe fn call_returning_handle(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<isize> {
        let object = unsafe { crate::jit::call_native(method_pointer, arguments) }? as Ptr;
        if object.is_null() {
            return Ok(0);
        }
        Ok(unsafe { (self.api.gchandle_new)(object, 0) } as isize)
    }

    unsafe fn call_returning_string(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        let string = unsafe { crate::jit::call_native(method_pointer, arguments) }? as usize;
        if string == 0 {
            return Ok(None);
        }
        unsafe { crate::memory::read_managed_string(string, crate::Backend::Mono) }.map(Some)
    }

    unsafe fn call_on_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<u64> {
        if arguments.len() > 5 {
            return Err(Error::TooManyArguments {
                given: arguments.len(),
                max: 5,
            });
        }
        let object = match receiver {
            0 => std::ptr::null_mut(),
            handle => unsafe { (self.api.gchandle_get_target)(handle as u32) },
        };
        let mut slots = vec![object as u64];
        slots.extend_from_slice(arguments);
        Ok(unsafe { crate::jit::call_native(method_pointer, &slots) }?)
    }

    fn free_object_handle(&self, handle: isize) -> Result<()> {
        unsafe { (self.api.gchandle_free)(handle as u32) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn params_match_by_full_name_and_alias() {
        let blit = names(&["UnityEngine.Texture", "UnityEngine.RenderTexture"]);
        assert!(params_match(
            &blit,
            &["UnityEngine.Texture", "UnityEngine.RenderTexture"]
        ));
        assert!(!params_match(
            &blit,
            &["UnityEngine.Texture", "UnityEngine.Material"]
        ));
        // A prefix only checks the leading parameters.
        assert!(params_match(&blit, &["UnityEngine.Texture"]));
        assert!(params_match(&blit, &[]));
        // Aliases resolve either way round.
        let ints = names(&["int", "System.Int32"]);
        assert!(params_match(&ints, &["System.Int32", "int"]));
        let natives = names(&["System.IntPtr", "System.UIntPtr", "System.Object"]);
        assert!(params_match(&natives, &["nint", "uintptr", "object"]));
        // Only a keyword or a `System` name spells a primitive.
        assert!(!params_match(&names(&["Game.Int32"]), &["int"]));
        assert!(!params_match(&names(&["Int32"]), &["int"]));
        // Asking for more parameters than the method has never matches.
        assert!(!params_match(&names(&["int"]), &["int", "int"]));
    }
}
