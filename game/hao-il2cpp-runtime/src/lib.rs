//! Hook and call into a Unity Il2Cpp game from inside its process.
//!
//! A mod is a `cdylib` loaded into the game (on Linux with `LD_PRELOAD`).
//! [`on_init`] runs once the game's Il2Cpp runtime has started, and from there
//! methods are found by name and hooked with ordinary closures. The closure's
//! types are checked against the method's real signature when the hook is
//! installed:
//!
//! ```no_run
//! use hao_il2cpp_runtime::{Il2Cpp, Object, Original};
//!
//! hao_il2cpp_runtime::on_init(|il2cpp: &'static Il2Cpp| {
//!     let health = il2cpp.class("Assembly-CSharp", "Assets.Scripts.Inventory__Items__Pickups", "PlayerHealth")?;
//!     // `int Heal(float amount, bool allowOverheal)`: the instance comes first.
//!     health.method("Heal", 2)?.hook(|this: Object, amount: f32, overheal: bool, original: Original<_, i32>| {
//!         original.call((this, amount * 2.0, overheal))
//!     })?;
//!     Ok(())
//! });
//! ```
//!
//! Methods are called the same way, with a tuple of arguments checked against
//! the signature. Outside a game, [`Il2Cpp::load`] and
//! [`Il2Cpp::init_standalone`] run a game's plain .NET code in an ordinary
//! process:
//!
//! ```no_run
//! use hao_il2cpp_runtime::{Il2Cpp, Il2CppString};
//!
//! fn main() -> hao_il2cpp_runtime::Result<()> {
//!     let il2cpp = Il2Cpp::load("Game/GameAssembly.so")?;
//!     il2cpp.init_standalone("Game/Game_Data/il2cpp_data")?;
//!
//!     let concat = il2cpp
//!         .class("mscorlib", "System", "String")?
//!         .methods()
//!         .find(|m| m.signature() == "static System.String Concat(System.String, System.String)")
//!         .expect("String.Concat(string, string)");
//!     let joined: Il2CppString = concat.call((il2cpp.string("Kia ")?, il2cpp.string("ora")?))?;
//!     assert_eq!(joined.to_rust().as_deref(), Some("Kia ora"));
//!     Ok(())
//! }
//! ```
//!
//! # Types known only at run time
//!
//! Code that takes its field and method names from a script or a config file
//! has no Rust type to name. It uses [`native::Value`]s instead, each checked
//! against the field or parameter it is for:
//!
//! | | |
//! |---|---|
//! | [`Field::value_type`] | a field's C type and what kind of value it holds |
//! | [`Field::read_value`], [`Field::write_value`] | the field's value, structs included |
//! | [`Field::write_object`] | an object stored in a static or an instance field |
//! | [`Method::native_arguments`], [`Method::native_return`] | the type and kind of each argument and of the result |
//! | [`Method::invoke_values`] | a call with such values, returning a managed exception as an error |
//! | [`Method::by_ref_parameter_type`] | the type of the variable a `ref` parameter points to |
//!
//! ```no_run
//! use hao_il2cpp_runtime::{Class, Object, Result};
//! use native::Value;
//!
//! /// Sets the `float` field `name` of `object`.
//! ///
//! /// # Safety
//! /// `object` must be an instance of `class`.
//! unsafe fn set_float(class: Class, object: Object, name: &str, value: f32) -> Result<()> {
//!     // SAFETY: the caller's promise.
//!     unsafe { class.field(name)?.write_value(Some(object), &Value::F32(value)) }
//! }
//! ```
//!
//! # Threads and the start of the runtime
//!
//! [`on_init`] waits for the runtime. [`Il2Cpp::started`] asks for it, and is
//! [`Error::NotStarted`] while the game is still starting;
//! [`Il2Cpp::started_attached`] attaches the calling thread too, which a
//! thread the game didn't start needs before it runs managed code.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

mod api;
mod array;
mod error;
mod field_object;
mod loader;
mod lookup_generation;
#[cfg(feature = "reflect")]
pub mod reflect;
mod shutdown;
mod started;
mod typed;

use std::{
    collections::HashMap,
    ffi::{c_void, CStr, CString},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use native::Library;

pub use api::{Api, Ptr};
pub use array::Array;
pub use error::{Error, Result};
pub use loader::{init_thread, on_init};
pub use lookup_generation::{invalidate_failed_lookups, lookup_generation};
pub use started::game_assembly_beside_executable;
pub use typed::{
    element, HookCallback, Il2CppString, Il2CppValue, MethodArgs, Object, Original, Parameter,
    Signature, SystemType, TypeInfo, ValueCheck,
};

/// Where a managed array's elements start, from the array object's address:
/// after its header (class, monitor, bounds and length, a pointer each).
pub const ARRAY_HEADER_SIZE: usize = 4 * std::mem::size_of::<usize>();

/// The hidden last argument of every Il2Cpp method (`const MethodInfo*`).
pub type MethodInfo = Ptr;

/// Whether `path` is a game binary: `GameAssembly.so`, `GameAssembly.dll` or any other `GameAssembly.*`.
/// Both `/` and `\\` separate directories, as Windows paths can show up on Linux under Wine.
pub fn is_game_assembly(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref().to_string_lossy();
    path.rsplit(['/', '\\'])
        .next()
        .is_some_and(|name| name.starts_with("GameAssembly."))
}

/// The game binary in a game folder, whichever platform the game was built for.
pub fn find_game_assembly(dir: impl AsRef<Path>) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.is_file() && is_game_assembly(p))
}

/// The game binary mapped into this process, if any, by its full path. On
/// Linux this includes a Windows `GameAssembly.dll` that Wine/Proton mapped,
/// which the dynamic loader doesn't know about.
pub fn loaded_game_assembly() -> Option<PathBuf> {
    Library::find_mapped("GameAssembly")
        .ok()
        .map(|image| image.path)
}

/// Errors unless `path` is a binary this build can load: ELF on Unix, PE on Windows.
fn check_format(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut magic = [0u8; 4];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic));
    let (elf, pe) = (magic == *b"\x7fELF", magic.starts_with(b"MZ"));
    match read {
        Ok(()) if cfg!(unix) && pe => Err(Error::UnsupportedBinary(format!(
            "{} is a Windows binary (a Windows build running under Wine/Proton), which a Linux mod can't load yet",
            path.display()
        ))),
        Ok(()) if cfg!(windows) && elf => Err(Error::UnsupportedBinary(format!("{} is not a Windows binary", path.display()))),
        _ => Ok(()),
    }
}

static INSTANCE: OnceLock<Il2Cpp> = OnceLock::new();

/// The game's Il2Cpp runtime.
pub struct Il2Cpp {
    api: Api,
    library: Library,
    /// `MethodInfo*` by metadata token, per `Il2CppImage*`, filled the first
    /// time [`Il2Cpp::method`] looks in an image.
    methods_by_token: Mutex<HashMap<usize, HashMap<u32, usize>>>,
    /// Whether `il2cpp_runtime_invoke` takes a value type's `this` in its
    /// box, once [`Method::invoke_values`] found out.
    #[cfg(target_arch = "x86_64")]
    invokes_values_in_their_box: OnceLock<bool>,
}

fn cstring(value: &str) -> Result<CString> {
    CString::new(value).map_err(|_| Error::Nul(value.to_owned()))
}

pub(crate) unsafe fn c_str<'a>(value: *const std::ffi::c_char) -> &'a str {
    if value.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(value) }.to_str().unwrap_or("")
    }
}

impl Il2Cpp {
    fn new(api: Api, library: Library) -> Self {
        Self {
            api,
            library,
            methods_by_token: Mutex::new(HashMap::new()),
            #[cfg(target_arch = "x86_64")]
            invokes_values_in_their_box: OnceLock::new(),
        }
    }

    fn install(library: Library) -> Result<&'static Il2Cpp> {
        let api = Api::load(&library)?;
        tracing::debug!("loaded the il2cpp_* API from the game binary");
        Ok(INSTANCE.get_or_init(|| Il2Cpp::new(api, library)))
    }

    /// The runtime of the game binary already loaded in this process.
    ///
    /// The binary is loaded before the game starts the runtime in it. Until
    /// [`has_started`](Il2Cpp::has_started), nothing else of the runtime may
    /// be used: [`Il2Cpp::started`] checks that, and [`on_init`] waits for it.
    pub fn loaded() -> Result<&'static Il2Cpp> {
        if let Some(il2cpp) = INSTANCE.get() {
            return Ok(il2cpp);
        }
        let path = loaded_game_assembly()
            .ok_or_else(|| Error::NotFound("a loaded GameAssembly".into()))?;
        check_format(&path)?;
        tracing::debug!(path = %path.display(), "using the loaded game binary");
        Self::install(Library::loaded(&path).map_err(Error::Load)?)
    }

    /// Loads a game binary into this process, e.g. to run a game's code without Unity.
    pub fn load(path: impl AsRef<Path>) -> Result<&'static Il2Cpp> {
        if let Some(il2cpp) = INSTANCE.get() {
            return Ok(il2cpp);
        }
        check_format(path.as_ref())?;
        tracing::debug!(path = %path.as_ref().display(), "loading the game binary");
        let library = unsafe { Library::open(path.as_ref()) }.map_err(Error::Load)?;
        Self::install(library)
    }

    /// The instance set up by [`Il2Cpp::loaded`] or [`Il2Cpp::load`].
    pub fn get() -> Option<&'static Il2Cpp> {
        INSTANCE.get()
    }

    /// The raw `il2cpp_*` functions, for anything this crate doesn't wrap.
    pub fn api(&self) -> &Api {
        &self.api
    }

    /// Starts the runtime without Unity, given the game's `<Game>_Data/il2cpp_data` folder.
    /// Only the game's pure .NET code can run this way; anything calling into Unity will fail.
    pub fn init_standalone(&self, data_dir: impl AsRef<Path>) -> Result<()> {
        tracing::debug!(data_dir = %data_dir.as_ref().display(), "starting Il2Cpp without Unity");
        let data_dir = cstring(&data_dir.as_ref().to_string_lossy())?;
        unsafe {
            (self.api.il2cpp_set_data_dir)(data_dir.as_ptr());
            if (self.api.il2cpp_init)(c"hao".as_ptr()) == 0 {
                return Err(Error::Init);
            }
        }
        loader::record_init_thread();
        invalidate_failed_lookups();
        Ok(())
    }

    /// The name `il2cpp_type_get_name` gives a type (`Il2CppType*`), copied
    /// out of the runtime's allocation, which is then freed; `None` for null.
    pub(crate) fn type_name(&self, ty: Ptr) -> Option<String> {
        unsafe {
            let name = (self.api.il2cpp_type_get_name)(ty);
            if name.is_null() {
                return None;
            }
            let copied = CStr::from_ptr(name).to_string_lossy().into_owned();
            (self.api.il2cpp_free)(name.cast());
            Some(copied)
        }
    }

    /// Whether the game has started the runtime (`il2cpp_init` has returned).
    /// Safe to ask at any time, from any thread; for code that polls instead
    /// of waiting with [`on_init`]. [`Il2Cpp::started`] is the whole check.
    ///
    /// ```no_run
    /// fn main() -> hao_il2cpp_runtime::Result<()> {
    ///     let il2cpp = hao_il2cpp_runtime::Il2Cpp::loaded()?;
    ///     if il2cpp.has_started() {
    ///         il2cpp.attach_thread();
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn has_started(&self) -> bool {
        loader::has_started(self)
    }

    /// Lets the calling thread run managed code. Needed on threads the game didn't start.
    ///
    /// Only once the runtime [has started](Il2Cpp::has_started): before that,
    /// this makes the runtime's collector start early, and the game aborts
    /// when it then starts the runtime itself.
    ///
    /// A thread may stay attached until the game quits. The game's
    /// `il2cpp_shutdown` would wait for it for good, so this hooks that
    /// function, and the call is left out while such a thread is attached.
    pub fn attach_thread(&self) {
        unsafe {
            if !(self.api.il2cpp_thread_current)().is_null() {
                return;
            }
            shutdown::watch(&self.library);
            shutdown::thread_attached();
            (self.api.il2cpp_thread_attach)((self.api.il2cpp_domain_get)());
        }
    }

    /// Takes the calling thread back out of the runtime, undoing
    /// [`Il2Cpp::attach_thread`]: a thread that ends while attached stalls the
    /// collector. Does nothing on a thread that isn't attached.
    pub fn detach_thread(&self) {
        unsafe {
            let thread = (self.api.il2cpp_thread_current)();
            if !thread.is_null() {
                (self.api.il2cpp_thread_detach)(thread);
                shutdown::thread_detached();
            }
        }
    }

    /// The class of a type (`Il2CppType*`, e.g. from the raw
    /// `il2cpp_field_get_type` or `il2cpp_method_get_param`), with generic
    /// arguments applied; `None` when the runtime has none for it.
    ///
    /// # Safety
    /// `il2cpp_type` must be a live `Il2CppType*` of this runtime.
    pub unsafe fn class_from_type(&'static self, il2cpp_type: Ptr) -> Option<Class> {
        let class = unsafe { (self.api.il2cpp_class_from_type)(il2cpp_type) };
        (!class.is_null()).then_some(Class {
            il2cpp: self,
            ptr: class,
        })
    }

    /// Finds a class, e.g. `class("Assembly-CSharp", "Game.Player", "Health")`.
    pub fn class(&'static self, assembly: &str, namespace: &str, name: &str) -> Result<Class> {
        let (assembly_c, namespace_c, name_c) =
            (cstring(assembly)?, cstring(namespace)?, cstring(name)?);
        let class = unsafe {
            let domain = (self.api.il2cpp_domain_get)();
            let opened = (self.api.il2cpp_domain_assembly_open)(domain, assembly_c.as_ptr());
            if opened.is_null() {
                return Err(Error::NotFound(format!("assembly {}", assembly)));
            }
            let image = (self.api.il2cpp_assembly_get_image)(opened);
            (self.api.il2cpp_class_from_name)(image, namespace_c.as_ptr(), name_c.as_ptr())
        };
        if class.is_null() {
            return Err(Error::NotFound(format!(
                "class {}.{} in {}",
                namespace, name, assembly
            )));
        }
        tracing::trace!(assembly, namespace, name, "found class");
        Ok(Class {
            il2cpp: self,
            ptr: class,
        })
    }

    /// Finds a live method by the metadata `token` that `hao-il2cpp` emits as a
    /// proxy's identity (and that `hao_il2cpp::Binary::method_pointer` maps to a
    /// static code address offline). This is the online mirror: `(image, token)`
    /// to a live `MethodInfo` you can [`Method::call`](crate::Method::call) or
    /// [`Method::hook`](crate::Method::hook).
    ///
    /// `image_name` is matched with or without a `.dll` suffix (il2cpp reports
    /// image names like `Assembly-CSharp.dll`). The image is opened on demand;
    /// the first lookup in an image indexes all of its methods by token, so
    /// later ones are a map lookup.
    pub fn method(&'static self, image_name: &str, token: u32) -> Result<Method> {
        let assembly = cstring(image_name.strip_suffix(".dll").unwrap_or(image_name))?;
        let image = unsafe {
            let domain = (self.api.il2cpp_domain_get)();
            let opened = (self.api.il2cpp_domain_assembly_open)(domain, assembly.as_ptr());
            if opened.is_null() {
                return Err(Error::NotFound(format!("assembly {image_name}")));
            }
            Image {
                il2cpp: self,
                ptr: (self.api.il2cpp_assembly_get_image)(opened),
            }
        };
        let mut indexed = self
            .methods_by_token
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let by_token = indexed
            .entry(image.ptr as usize)
            .or_insert_with(|| image.methods_by_token());
        match by_token.get(&token) {
            Some(&method) => {
                tracing::trace!(image = image_name, token, "found method by token");
                Ok(Method {
                    il2cpp: self,
                    ptr: method as Ptr,
                })
            }
            None => Err(Error::NotFound(format!(
                "method with token {token:#x} in {image_name}"
            ))),
        }
    }

    /// A new managed string.
    pub fn string(&self, value: &str) -> Result<Il2CppString> {
        let value = cstring(value)?;
        Ok(Il2CppString(Object(unsafe {
            (self.api.il2cpp_string_new)(value.as_ptr())
        })))
    }

    /// A new managed `byte[]` holding a copy of `bytes`, e.g. to pass to
    /// `Texture2D.LoadRawTextureData`.
    pub fn byte_array(&'static self, bytes: &[u8]) -> Result<Object> {
        let class = self.class("mscorlib", "System", "Byte")?;
        // SAFETY: a `byte` is a `u8`.
        Ok(unsafe { Array::new(self, class, bytes) }?.object())
    }

    /// Reads a managed string, `None` for null.
    ///
    /// # Safety
    /// `string` must be null or a live `System.String`.
    pub unsafe fn read_string(&self, string: Object) -> Option<String> {
        if string.is_null() {
            return None;
        }
        unsafe {
            let length = (self.api.il2cpp_string_length)(string.0).max(0) as usize;
            let chars =
                std::slice::from_raw_parts((self.api.il2cpp_string_chars)(string.0), length);
            Some(String::from_utf16_lossy(chars))
        }
    }

    /// Every assembly loaded in the current domain.
    pub fn assemblies(&'static self) -> Vec<Image> {
        let mut count: usize = 0;
        let domain = unsafe { (self.api.il2cpp_domain_get)() };
        let array = unsafe { (self.api.il2cpp_domain_get_assemblies)(domain, &mut count) };
        if array.is_null() || count == 0 {
            return Vec::new();
        }
        let ptrs = unsafe { std::slice::from_raw_parts(array, count) };
        ptrs.iter()
            .map(|&asm| {
                let image = unsafe { (self.api.il2cpp_assembly_get_image)(asm) };
                Image {
                    il2cpp: self,
                    ptr: image,
                }
            })
            .collect()
    }

    /// The class of a managed object.
    ///
    /// # Safety
    /// `object` must be a live managed object.
    pub unsafe fn class_of(&'static self, object: Object) -> Class {
        Class {
            il2cpp: self,
            ptr: unsafe { (self.api.il2cpp_object_get_class)(object.0) },
        }
    }

    /// Extracts a human-readable message from a managed exception object by
    /// calling its `ToString()` method. Falls back to the class name if
    /// `ToString()` fails.
    ///
    /// # Safety
    /// `exception` must be a non-null, live managed exception object.
    pub unsafe fn exception_message(&self, exception: Ptr) -> String {
        let cls = (self.api.il2cpp_object_get_class)(exception);
        let class_name = if cls.is_null() {
            "UnknownException"
        } else {
            c_str((self.api.il2cpp_class_get_name)(cls))
        };

        if !cls.is_null() {
            if let Ok(to_string) = cstring("ToString") {
                let method =
                    (self.api.il2cpp_class_get_method_from_name)(cls, to_string.as_ptr(), 0);
                if !method.is_null() {
                    let mut nested: Ptr = std::ptr::null_mut();
                    let str_obj = (self.api.il2cpp_runtime_invoke)(
                        method,
                        exception,
                        std::ptr::null_mut(),
                        &mut nested,
                    );
                    if nested.is_null() && !str_obj.is_null() {
                        if let Some(s) = self.read_string(Object(str_obj)) {
                            return s;
                        }
                    }
                }
            }
        }

        format!("{class_name} (could not read exception message)")
    }
}

/// A managed class (`Il2CppClass*`).
#[derive(Clone, Copy)]
pub struct Class {
    il2cpp: &'static Il2Cpp,
    ptr: Ptr,
}

unsafe impl Send for Class {}
unsafe impl Sync for Class {}

impl Class {
    /// The `Il2CppClass*`, to pass to raw [`Api`] functions.
    pub fn as_ptr(&self) -> Ptr {
        self.ptr
    }

    /// The class's simple name, e.g. `PlayerHealth`; nested classes give their own name only.
    pub fn name(&self) -> &'static str {
        unsafe { c_str((self.il2cpp.api.il2cpp_class_get_name)(self.ptr)) }
    }

    /// The class's namespace, e.g. `UnityEngine`; empty for the global namespace.
    pub fn namespace(&self) -> &'static str {
        unsafe { c_str((self.il2cpp.api.il2cpp_class_get_namespace)(self.ptr)) }
    }

    /// The class this one derives from; `None` for `System.Object` and for
    /// interfaces.
    pub fn parent(&self) -> Option<Class> {
        let parent = unsafe { (self.il2cpp.api.il2cpp_class_get_parent)(self.ptr) };
        (!parent.is_null()).then_some(Class {
            il2cpp: self.il2cpp,
            ptr: parent,
        })
    }

    /// Whether this class is `base` or derives from it, however far up.
    /// Interfaces a class implements don't count.
    pub fn is_subclass_of(&self, base: Class) -> bool {
        unsafe { (self.il2cpp.api.il2cpp_class_is_subclass_of)(self.ptr, base.ptr, false) }
    }

    /// Finds a method by name and parameter count (`-1` for any).
    pub fn method(&self, name: &str, parameter_count: i32) -> Result<Method> {
        let c_name = cstring(name)?;
        let method = unsafe {
            (self.il2cpp.api.il2cpp_class_get_method_from_name)(
                self.ptr,
                c_name.as_ptr(),
                parameter_count,
            )
        };
        if method.is_null() {
            return Err(Error::NotFound(format!(
                "method {}.{}({} parameters)",
                self.name(),
                name,
                parameter_count
            )));
        }
        tracing::trace!(class = self.name(), name, parameter_count, "found method");
        Ok(Method {
            il2cpp: self.il2cpp,
            ptr: method,
        })
    }

    /// Allocates an object of this class without running a constructor; call
    /// `.ctor` on it with [`Method::call`].
    pub fn new_object(&self) -> Object {
        Object(unsafe { (self.il2cpp.api.il2cpp_object_new)(self.ptr) })
    }

    /// The class's `System.Type`, as `typeof` gives it.
    pub fn type_object(&self) -> Object {
        Object(unsafe {
            (self.il2cpp.api.il2cpp_type_get_object)((self.il2cpp.api.il2cpp_class_get_type)(
                self.ptr,
            ))
        })
    }

    /// Every method declared by the class, e.g. to pick an overload by [`Method::signature`].
    pub fn methods(&self) -> impl Iterator<Item = Method> + '_ {
        let mut iter: Ptr = std::ptr::null_mut();
        std::iter::from_fn(move || {
            let method = unsafe { (self.il2cpp.api.il2cpp_class_get_methods)(self.ptr, &mut iter) };
            (!method.is_null()).then_some(Method {
                il2cpp: self.il2cpp,
                ptr: method,
            })
        })
    }

    /// A field by name, with its type, offset and whether it is static.
    pub fn field(&self, name: &str) -> Result<Field> {
        let c_name = cstring(name)?;
        let field = unsafe {
            (self.il2cpp.api.il2cpp_class_get_field_from_name)(self.ptr, c_name.as_ptr())
        };
        if field.is_null() {
            return Err(Error::NotFound(format!("field {}.{}", self.name(), name)));
        }
        Ok(Field {
            il2cpp: self.il2cpp,
            ptr: field,
        })
    }

    /// Every field declared by the class.
    pub fn fields(&self) -> impl Iterator<Item = Field> + '_ {
        let mut iter: Ptr = std::ptr::null_mut();
        std::iter::from_fn(move || {
            let field = unsafe { (self.il2cpp.api.il2cpp_class_get_fields)(self.ptr, &mut iter) };
            (!field.is_null()).then_some(Field {
                il2cpp: self.il2cpp,
                ptr: field,
            })
        })
    }

    /// The byte offset of an instance field from the start of an object.
    pub fn field_offset(&self, name: &str) -> Result<usize> {
        Ok(self.field(name)?.offset())
    }
}

/// A loaded assembly image, containing classes.
#[derive(Clone, Copy)]
pub struct Image {
    il2cpp: &'static Il2Cpp,
    ptr: Ptr,
}

unsafe impl Send for Image {}
unsafe impl Sync for Image {}

impl Image {
    /// The image's file name, e.g. `Assembly-CSharp.dll`.
    pub fn name(&self) -> &'static str {
        unsafe { c_str((self.il2cpp.api.il2cpp_image_get_name)(self.ptr)) }
    }

    /// How many classes the image defines, including nested ones.
    pub fn class_count(&self) -> usize {
        unsafe { (self.il2cpp.api.il2cpp_image_get_class_count)(self.ptr) }
    }

    /// Every class the image defines, e.g. to search for one by name.
    pub fn classes(&self) -> impl Iterator<Item = Class> + '_ {
        let count = self.class_count();
        (0..count).map(move |i| {
            let ptr = unsafe { (self.il2cpp.api.il2cpp_image_get_class)(self.ptr, i) };
            Class {
                il2cpp: self.il2cpp,
                ptr,
            }
        })
    }

    /// Every method of the image's classes by its metadata token; the first
    /// method seen keeps a token shared by several.
    fn methods_by_token(&self) -> HashMap<u32, usize> {
        let mut by_token = HashMap::new();
        for class in self.classes() {
            for method in class.methods() {
                by_token
                    .entry(method.token())
                    .or_insert(method.ptr as usize);
            }
        }
        by_token
    }
}

/// A managed field (`FieldInfo*`).
#[derive(Clone, Copy)]
pub struct Field {
    il2cpp: &'static Il2Cpp,
    ptr: Ptr,
}

unsafe impl Send for Field {}
unsafe impl Sync for Field {}

/// `FIELD_ATTRIBUTE_STATIC` in the field's flags.
const FIELD_STATIC: i32 = 0x0010;

impl Field {
    /// The `FieldInfo*`, to pass to raw [`Api`] functions.
    pub fn as_ptr(&self) -> Ptr {
        self.ptr
    }

    /// The field's name as declared, e.g. `_health` or `<Health>k__BackingField`.
    pub fn name(&self) -> &'static str {
        unsafe { c_str((self.il2cpp.api.il2cpp_field_get_name)(self.ptr)) }
    }

    /// The managed type name, e.g. `System.Single`.
    pub fn type_name(&self) -> String {
        let ty = unsafe { (self.il2cpp.api.il2cpp_field_get_type)(self.ptr) };
        self.il2cpp.type_name(ty).unwrap_or_default()
    }

    /// The byte offset from the start of an object (for instance fields), with
    /// [`read_field`]/[`write_field`]. A static field's is into its class's
    /// static storage, not an object.
    pub fn offset(&self) -> usize {
        unsafe { (self.il2cpp.api.il2cpp_field_get_offset)(self.ptr) }
    }

    /// Whether the field is static, so it lives with the class rather than at
    /// [`Field::offset`] in each object.
    pub fn is_static(&self) -> bool {
        unsafe { (self.il2cpp.api.il2cpp_field_get_flags)(self.ptr) & FIELD_STATIC != 0 }
    }

    /// The field type's kind (`int`, `float`, class, value type, ...), e.g. to
    /// pick the `T` for [`Field::read`].
    pub fn element_type(&self) -> typed::ElementType {
        let ty = unsafe { (self.il2cpp.api.il2cpp_field_get_type)(self.ptr) };
        let raw = unsafe { (self.il2cpp.api.il2cpp_type_get_type)(ty) };
        typed::ElementType::from(raw)
    }

    /// Reads this field's value from `object`. A static field has no place
    /// in an object: its value is read from the class, as
    /// [`Field::read_static`] does, and `object` is ignored.
    ///
    /// # Safety
    /// `T` must match the field's layout, and `object` must be an instance of
    /// the field's class.
    pub unsafe fn read<T: Copy>(&self, object: Object) -> T {
        if self.is_static() {
            return unsafe { self.read_static() };
        }
        unsafe { read_field(object, self.offset()) }
    }

    /// Writes this field's value on `object`, or on the class for a static
    /// field, as [`Field::write_static`] does. Only for fields that don't
    /// hold references: [`Field::write_object`] stores an object.
    ///
    /// # Safety
    /// As for [`Field::read`].
    pub unsafe fn write<T: Copy>(&self, object: Object, value: T) {
        if self.is_static() {
            return unsafe { self.write_static(value) };
        }
        unsafe { write_field(object, self.offset(), value) }
    }

    /// Reads this static field's value, running the class's static
    /// constructor first if it hasn't run.
    ///
    /// # Safety
    /// The field must be static ([`Field::is_static`]) and `T` must match its
    /// layout.
    pub unsafe fn read_static<T: Copy>(&self) -> T {
        let mut value = std::mem::MaybeUninit::<T>::uninit();
        unsafe {
            (self.il2cpp.api.il2cpp_field_static_get_value)(self.ptr, value.as_mut_ptr().cast());
            value.assume_init()
        }
    }

    /// Writes this static field's value. Only for a field whose value is
    /// stored in it, such as a number or a struct. The runtime takes an
    /// object or a pointer itself, not the address of one as this passes:
    /// [`Field::write_object`] stores an object, and [`Field::write_value`] a
    /// pointer.
    ///
    /// # Safety
    /// As for [`Field::read_static`], and the field must not be of a
    /// reference or pointer type.
    pub unsafe fn write_static<T: Copy>(&self, value: T) {
        let mut value = value;
        unsafe {
            (self.il2cpp.api.il2cpp_field_static_set_value)(self.ptr, (&raw mut value).cast());
        }
    }
}

/// Keeps an object alive: a strong handle the collector counts as a
/// reference. The collector doesn't scan Rust memory, so objects kept
/// between calls (in statics or closures) need one. Freed on drop.
pub struct GcHandle {
    il2cpp: &'static Il2Cpp,
    handle: Ptr,
}

unsafe impl Send for GcHandle {}
unsafe impl Sync for GcHandle {}

impl GcHandle {
    /// A strong handle on `object`, which stays alive until the handle is
    /// dropped. The object isn't pinned; Il2Cpp's collector doesn't move
    /// objects either way.
    pub fn new(il2cpp: &'static Il2Cpp, object: Object) -> Self {
        Self {
            il2cpp,
            handle: unsafe { (il2cpp.api.il2cpp_gchandle_new)(object.0, false) },
        }
    }

    /// The object the handle keeps alive.
    pub fn target(&self) -> Object {
        Object(unsafe { (self.il2cpp.api.il2cpp_gchandle_get_target)(self.handle) })
    }
}

impl Drop for GcHandle {
    fn drop(&mut self) {
        unsafe { (self.il2cpp.api.il2cpp_gchandle_free)(self.handle) }
    }
}

/// A managed method (`MethodInfo*`).
#[derive(Clone, Copy)]
pub struct Method {
    il2cpp: &'static Il2Cpp,
    ptr: Ptr,
}

unsafe impl Send for Method {}
unsafe impl Sync for Method {}

impl Method {
    /// The `MethodInfo*`, passed as the last argument when calling the method.
    pub fn as_ptr(&self) -> MethodInfo {
        self.ptr
    }

    /// The method's name, e.g. `Heal`, `.ctor` or `get_Health`.
    pub fn name(&self) -> &'static str {
        unsafe { c_str((self.il2cpp.api.il2cpp_method_get_name)(self.ptr)) }
    }

    /// This method's metadata token: the `MethodDef` token (`0x06`-prefixed) that
    /// `hao-il2cpp` emits as a proxy's identity and `Binary::method_pointer` maps
    /// to a static code address. Resolve a token back to a live method with
    /// [`Il2Cpp::method`].
    pub fn token(&self) -> u32 {
        unsafe { (self.il2cpp.api.il2cpp_method_get_token)(self.ptr) }
    }

    /// The method's compiled code. Call it with the instance first (for instance
    /// methods), then the arguments, then [`Method::as_ptr`].
    ///
    /// Fails with [`Error::NotFound`] when the method has none: abstract and
    /// interface methods, generic method definitions, and methods stripped
    /// from the build.
    pub fn code(&self) -> Result<*mut c_void> {
        let code = self.method_pointer();
        if code.is_null() {
            return Err(Error::NotFound(format!(
                "compiled code for {} (its methodPointer is null)",
                self.name()
            )));
        }
        Ok(code)
    }

    /// `MethodInfo::methodPointer`, its first field; null when there is no code.
    pub(crate) fn method_pointer(&self) -> *mut c_void {
        unsafe { *(self.ptr as *const *mut c_void) }
    }

    /// Calls the method through `il2cpp_runtime_invoke`, which catches managed
    /// exceptions: one comes back as [`Error::Exception`]. Each element of
    /// `args` is a pointer to the argument value (for value types) or the
    /// object pointer itself (for reference types). Giving a different
    /// number of them than the method has parameters is an
    /// [`Error::Signature`]. [`Method::invoke_values`] takes values and
    /// checks them.
    ///
    /// # Safety
    /// `this` must be an instance of the method's class (null for a static
    /// method; for a value type's method, what this version of the runtime
    /// takes: the boxed value or its address), and each of `args` what the parameter in its place takes.
    pub unsafe fn runtime_invoke(&self, this: Object, args: &mut [Ptr]) -> Result<Object> {
        if args.len() != self.parameter_count() as usize {
            return Err(Error::Signature(format!(
                "{}: expected {} arguments, got {}",
                self.signature(),
                self.parameter_count(),
                args.len()
            )));
        }
        let args_ptr = if args.is_empty() {
            std::ptr::null_mut()
        } else {
            args.as_mut_ptr()
        };
        let mut exception: Ptr = std::ptr::null_mut();
        let result = unsafe {
            (self.il2cpp.api.il2cpp_runtime_invoke)(
                self.ptr,
                this.0,
                args_ptr as *mut Ptr,
                &mut exception,
            )
        };
        if !exception.is_null() {
            let msg = unsafe { self.il2cpp.exception_message(exception) };
            return Err(Error::Exception(msg));
        }
        Ok(Object(result))
    }

    /// Redirects every call of the method to `detour`, which has the method's
    /// signature as described on [`Method::code`]. Inside the detour, [`original!`]
    /// gets a function that calls the original code. [`Method::hook`] is the safe,
    /// typed version of this.
    ///
    /// The hook stays in place when the returned value is dropped.
    ///
    /// # Safety
    /// `detour` must be an `extern "C"` function with exactly the method's signature.
    pub unsafe fn hook_raw(&self, detour: *mut u8) -> Result<MethodHook> {
        let code = self.code()?;
        let mut hook = unsafe {
            hooking::TrampolineHook::create(
                typed::code_address(code)?,
                typed::code_address(detour)?,
            )
        }
        .map_err(Error::Hook)?;
        unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
        tracing::debug!(method = self.name(), ?code, "hooked (raw)");
        Ok(MethodHook(hook))
    }
}

/// An applied method hook. Dropping it leaves the hook in place.
pub struct MethodHook(pub(crate) hooking::TrampolineHook<'static>);

impl MethodHook {
    /// Takes the hook out, so calls run the method's original code again.
    pub fn remove(mut self) -> Result<()> {
        unsafe { self.0.remove_hook() }.map_err(Error::Hook)?;
        tracing::debug!(code = ?self.0.target(), "removed hook");
        Ok(())
    }
}

#[cfg(target_arch = "x86_64")]
pub use typed::{
    native_abi_flavor, InvokeValue, NativeArgument, NativeKind, NativeReturn, ValueField,
    ValueLayout,
};
pub use typed::{ElementType, VoidBlockHook};
#[cfg(target_arch = "x86_64")]
pub use typed::{GenericHookMeta, GenericParam, ParamSlot};

/// Reads a managed object's field at `offset` (from [`Class::field_offset`]).
///
/// # Safety
/// `object` must be a live object with a field of type `T` at `offset`.
pub unsafe fn read_field<T: Copy>(object: Object, offset: usize) -> T {
    unsafe { std::ptr::read_unaligned((object.0 as *const u8).add(offset) as *const T) }
}

/// Writes a managed object's field at `offset`. Only for fields that don't
/// hold references: [`Field::write_object`] stores an object.
///
/// # Safety
/// `object` must be a live object with a field of type `T` at `offset`.
pub unsafe fn write_field<T: Copy>(object: Object, offset: usize, value: T) {
    unsafe { std::ptr::write_unaligned((object.0 as *mut u8).add(offset) as *mut T, value) }
}

/// Inside a detour from [`Method::hook_raw`], gets the function that calls the
/// original method. Must be the first thing the detour does. Re-exported from
/// [`hooking`].
pub use hooking::original;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// An `Il2Cpp` whose functions abort unless `stub` replaces them.
    fn fake_il2cpp(stub: impl FnOnce(&mut Api)) -> &'static Il2Cpp {
        let mut api = Api::aborting_for_tests();
        stub(&mut api);
        Box::leak(Box::new(Il2Cpp::new(api, Library::current().unwrap())))
    }

    unsafe extern "C" fn method_name(_method: Ptr) -> *const std::ffi::c_char {
        c"Stripped".as_ptr()
    }

    #[test]
    fn method_without_code_is_an_error_not_a_null_call() {
        let il2cpp = fake_il2cpp(|api| api.il2cpp_method_get_name = method_name);
        // A `MethodInfo` whose first field, `methodPointer`, is null.
        let method_info: &'static mut [usize; 8] = Box::leak(Box::new([0; 8]));
        let method = Method {
            il2cpp,
            ptr: method_info.as_mut_ptr().cast(),
        };
        assert!(matches!(method.code(), Err(Error::NotFound(_))));
        assert!(method.call::<(), ()>(()).is_err());
        assert!(method
            .hook(|original: Original<(), ()>| original.call(()))
            .is_err());
        assert!(unsafe { method.hook_raw(method_name as *mut u8) }.is_err());
    }

    static NAMES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
    static NAMES_FREED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn type_get_name(_ty: Ptr) -> *mut std::ffi::c_char {
        NAMES_ALLOCATED.fetch_add(1, Ordering::SeqCst);
        CString::new("System.Single").unwrap().into_raw()
    }

    unsafe extern "C" fn free(pointer: *mut c_void) {
        NAMES_FREED.fetch_add(1, Ordering::SeqCst);
        drop(unsafe { CString::from_raw(pointer.cast()) });
    }

    unsafe extern "C" fn field_get_type(_field: Ptr) -> Ptr {
        std::ptr::NonNull::dangling().as_ptr()
    }

    unsafe extern "C" fn method_get_return_type(_method: Ptr) -> Ptr {
        std::ptr::NonNull::dangling().as_ptr()
    }

    #[test]
    fn type_names_are_copied_then_freed() {
        let il2cpp = fake_il2cpp(|api| {
            api.il2cpp_type_get_name = type_get_name;
            api.il2cpp_free = free;
            api.il2cpp_field_get_type = field_get_type;
            api.il2cpp_method_get_return_type = method_get_return_type;
        });
        let field = Field {
            il2cpp,
            ptr: std::ptr::NonNull::dangling().as_ptr(),
        };
        let method = Method {
            il2cpp,
            ptr: std::ptr::NonNull::dangling().as_ptr(),
        };
        assert_eq!(field.type_name(), "System.Single");
        assert_eq!(method.return_type_name(), "System.Single");
        assert_eq!(NAMES_ALLOCATED.load(Ordering::SeqCst), 2);
        assert_eq!(NAMES_FREED.load(Ordering::SeqCst), 2);
    }

    /// A fake image of 3 classes with 4 methods each; a `MethodInfo*` is
    /// `1 + class * 4 + index` and its token `0x0600_0001 + class * 4 + index`.
    mod token_image {
        use super::*;

        pub static TOKENS_READ: AtomicUsize = AtomicUsize::new(0);

        pub unsafe extern "C" fn domain_get() -> Ptr {
            std::ptr::NonNull::dangling().as_ptr()
        }
        pub unsafe extern "C" fn domain_assembly_open(
            _domain: Ptr,
            name: *const std::ffi::c_char,
        ) -> Ptr {
            match unsafe { CStr::from_ptr(name) }.to_bytes() {
                b"Game" => 0x1000 as Ptr,
                _ => std::ptr::null_mut(),
            }
        }
        pub unsafe extern "C" fn assembly_get_image(assembly: Ptr) -> Ptr {
            (assembly as usize + 1) as Ptr
        }
        pub unsafe extern "C" fn image_get_class_count(_image: Ptr) -> usize {
            3
        }
        pub unsafe extern "C" fn image_get_class(_image: Ptr, index: usize) -> Ptr {
            (0x100 + index) as Ptr
        }
        pub unsafe extern "C" fn class_get_methods(class: Ptr, iter: *mut Ptr) -> Ptr {
            let next = unsafe { *iter } as usize;
            if next == 4 {
                return std::ptr::null_mut();
            }
            unsafe { *iter = (next + 1) as Ptr };
            (1 + (class as usize - 0x100) * 4 + next) as Ptr
        }
        pub unsafe extern "C" fn method_get_token(method: Ptr) -> u32 {
            TOKENS_READ.fetch_add(1, Ordering::SeqCst);
            0x0600_0000 + method as u32
        }
    }

    #[test]
    fn method_by_token_indexes_an_image_once() {
        use token_image::*;
        let il2cpp = fake_il2cpp(|api| {
            api.il2cpp_domain_get = domain_get;
            api.il2cpp_domain_assembly_open = domain_assembly_open;
            api.il2cpp_assembly_get_image = assembly_get_image;
            api.il2cpp_image_get_class_count = image_get_class_count;
            api.il2cpp_image_get_class = image_get_class;
            api.il2cpp_class_get_methods = class_get_methods;
            api.il2cpp_method_get_token = method_get_token;
        });
        let last = il2cpp.method("Game.dll", 0x0600_000c).unwrap();
        assert_eq!(last.as_ptr() as usize, 12);
        assert_eq!(TOKENS_READ.load(Ordering::SeqCst), 12);
        let first = il2cpp.method("Game", 0x0600_0001).unwrap();
        assert_eq!(first.as_ptr() as usize, 1);
        assert!(matches!(
            il2cpp.method("Game", 0x0600_0042),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            il2cpp.method("Missing", 0x0600_0001),
            Err(Error::NotFound(_))
        ));
        assert_eq!(TOKENS_READ.load(Ordering::SeqCst), 12, "indexed once");
    }

    static STATIC_VALUE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(42);

    unsafe extern "C" fn static_field_flags(_field: Ptr) -> i32 {
        FIELD_STATIC
    }
    unsafe extern "C" fn static_get_value(_field: Ptr, value: *mut c_void) {
        unsafe {
            value
                .cast::<i32>()
                .write(STATIC_VALUE.load(Ordering::SeqCst))
        };
    }
    unsafe extern "C" fn static_set_value(_field: Ptr, value: *mut c_void) {
        STATIC_VALUE.store(unsafe { value.cast::<i32>().read() }, Ordering::SeqCst);
    }
    unsafe extern "C" fn static_field_offset(_field: Ptr) -> usize {
        // Into the class's static storage; within the object it lands on 7.
        2 * std::mem::size_of::<usize>()
    }

    #[test]
    fn a_static_field_is_read_and_written_on_its_class() {
        let il2cpp = fake_il2cpp(|api| {
            api.il2cpp_field_get_flags = static_field_flags;
            api.il2cpp_field_get_offset = static_field_offset;
            api.il2cpp_field_static_get_value = static_get_value;
            api.il2cpp_field_static_set_value = static_set_value;
        });
        let field = Field {
            il2cpp,
            ptr: std::ptr::NonNull::dangling().as_ptr(),
        };
        let mut object_memory = [0usize, 0, 7, 7];
        let object = Object(object_memory.as_mut_ptr().cast());
        unsafe {
            assert_eq!(field.read::<i32>(object), 42);
            assert_eq!(field.read_static::<i32>(), 42);
            field.write(object, 43i32);
            assert_eq!(field.read_static::<i32>(), 43);
            field.write_static(44i32);
            assert_eq!(field.read::<i32>(object), 44);
        }
        assert_eq!(object_memory, [0, 0, 7, 7]);
    }

    fn reference_type(element: i32, namespace: &'static str, name: &'static str) -> TypeInfo {
        TypeInfo {
            element,
            value_type: false,
            is_enum: false,
            byref: false,
            namespace,
            name,
        }
    }

    #[test]
    fn string_and_type_parameters_take_distinct_rust_types() {
        let string = reference_type(element::STRING, "System", "String");
        let system_type = reference_type(element::CLASS, "System", "Type");
        let other_class = reference_type(element::CLASS, "UnityEngine", "GameObject");
        assert!(!<Object as Il2CppValue>::matches(string));
        assert!(<Il2CppString as Il2CppValue>::matches(string));
        assert!(<SystemType as Il2CppValue>::matches(system_type));
        assert!(!<SystemType as Il2CppValue>::matches(string));
        assert!(!<SystemType as Il2CppValue>::matches(other_class));
        assert!(<Object as Il2CppValue>::matches(system_type));
        assert!(<Object as Il2CppValue>::matches(other_class));
    }

    #[test]
    fn game_assembly_names() {
        assert!(is_game_assembly("/games/Example/GameAssembly.so"));
        assert!(is_game_assembly("C:\\Games\\Example\\GameAssembly.dll"));
        assert!(!is_game_assembly("/games/Example/UnityPlayer.so"));
        assert!(!is_game_assembly("/games/Example/NotGameAssembly.dll"));
    }

    #[test]
    fn finds_and_checks_the_game_binary() {
        let dir = std::env::temp_dir().join(format!("hao-il2cpp-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("UnityPlayer.dll"), b"MZ\x90\x00").unwrap();
        std::fs::write(dir.join("GameAssembly.dll"), b"MZ\x90\x00").unwrap();
        let found = find_game_assembly(&dir).unwrap();
        assert_eq!(found, dir.join("GameAssembly.dll"));
        if cfg!(unix) {
            assert!(matches!(
                check_format(&found),
                Err(Error::UnsupportedBinary(_))
            ));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A Windows build under Wine/Proton: its `GameAssembly.dll` is mapped
    /// by Wine, not the dynamic loader, and must still be found and reported.
    #[cfg(target_os = "linux")]
    #[test]
    fn finds_a_game_binary_wine_mapped() {
        use std::os::fd::AsRawFd;

        let dir = std::env::temp_dir().join(format!("hao-wine-mapped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("GameAssembly.dll");
        let mut pe = vec![0u8; 4096];
        pe[..2].copy_from_slice(b"MZ");
        std::fs::write(&path, &pe).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let fd = file.as_raw_fd();
        let mapped = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd,
                0,
            )
        };
        assert_ne!(mapped, libc::MAP_FAILED);

        let found = loaded_game_assembly().expect("the mapped GameAssembly.dll is found");
        assert_eq!(found, path);
        assert!(matches!(
            check_format(&found),
            Err(Error::UnsupportedBinary(_))
        ));

        unsafe { libc::munmap(mapped, 4096) };
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
