//! [`Runtime`], the handle to a running .NET runtime, and what is behind it.

use std::{ffi::c_void, path::Path, sync::Arc};

use backend::RuntimeBackend;

// hao's types appear in this crate's own public API (`load_module`,
// `corlib_method_pointer`); a consumer that calls those depends on `hao`
// directly. The crate is not re-exported — using it is spelled `use hao::…`.
#[cfg(feature = "hao")]
use hao::{dotnet::entries::well_known::WellKnownMethod, Module};

#[cfg(feature = "coreclr")]
use crate::coreclr::{self, CoreClrOptions};
#[cfg(feature = "mono")]
use crate::mono::{self, MonoOptions};
// Without `hao` only the documentation names it.
#[cfg(any(feature = "hao", doc))]
use crate::Error;
use crate::{memory, CallArgs, ClrAbi, ClrObject, InvokeArg, MethodHandle, Result};

pub(crate) mod backend;
mod shared_runtime;
#[cfg(any(feature = "coreclr", feature = "mono"))]
pub(crate) mod type_names;

pub use shared_runtime::{runtime, set_runtime};

/// Which .NET runtime a [`Runtime`] is running on, which decides how native
/// pointers to managed methods are called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum Backend {
    /// .NET (Core) 8+, started with [`Runtime::coreclr`] or attached with
    /// [`Runtime::coreclr_attach`].
    CoreClr,
    /// Mono, started with [`Runtime::mono`] or attached with [`Runtime::mono_attach`].
    /// Its function pointers take a trailing exception argument.
    Mono,
}

/// A handle to a running .NET runtime. Cheap to clone.
#[derive(Clone)]
pub struct Runtime(pub(crate) Arc<dyn RuntimeBackend>);

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Runtime({:?})", self.backend())
    }
}

impl Runtime {
    /// Starts CoreCLR with the newest installed framework, or returns the
    /// already running instance. Only one CoreCLR can run per process.
    #[cfg(feature = "coreclr")]
    pub fn coreclr() -> Result<Self> {
        Self::coreclr_with(&CoreClrOptions::default())
    }

    /// Starts CoreCLR with `options`. The options are ignored if it is already running.
    #[cfg(feature = "coreclr")]
    pub fn coreclr_with(options: &CoreClrOptions) -> Result<Self> {
        Self::coreclr_from(|| coreclr::CoreClr::new(options))
    }

    /// Attaches to a CoreCLR already running in this process, for a native mod
    /// loaded into a .NET game (e.g. Godot on CoreCLR). `host_handle`, `domain_id`
    /// and `create_delegate` (`coreclr_create_delegate`) are captured as the
    /// game's runtime initialises — see the `hao-godot` crate; `major` is the
    /// .NET major version. After this, assemblies can be loaded and methods
    /// called as usual. Returns the existing handle if hao already has one.
    #[cfg(feature = "coreclr")]
    pub fn coreclr_attach(
        host_handle: *mut c_void,
        domain_id: u32,
        create_delegate: *const c_void,
        major: u16,
    ) -> Result<Self> {
        Self::coreclr_from(|| {
            coreclr::CoreClr::attach(host_handle, domain_id, create_delegate, major)
        })
    }

    #[cfg(feature = "coreclr")]
    fn coreclr_from(make: impl FnOnce() -> Result<coreclr::CoreClr>) -> Result<Self> {
        static RUNTIME: std::sync::Mutex<Option<Runtime>> = std::sync::Mutex::new(None);
        Self::get_or_init(&RUNTIME, || Ok(Arc::new(make()?)))
    }

    /// Starts Mono, or returns the already running instance.
    #[cfg(feature = "mono")]
    pub fn mono(options: &MonoOptions) -> Result<Self> {
        Self::mono_with(|| mono::Mono::new(options))
    }

    /// Attaches to a Mono runtime already running in this process, for a mod
    /// loaded into a Unity Mono game. `options.library` names the game's own
    /// Mono; unset, a loaded Mono is found by its usual library names, passing
    /// over one that is loaded but not running. A Mono is never loaded here,
    /// so this fails if none is running.
    ///
    /// It also fails, with [`Error::Other`], while another thread is still
    /// starting Mono. A mod that is loaded before the game has started Mono
    /// can therefore call this in a loop until it succeeds.
    ///
    /// After this, assemblies can be loaded and methods called as usual.
    /// Returns the existing handle if hao already has one.
    #[cfg(feature = "mono")]
    pub fn mono_attach(options: &MonoOptions) -> Result<Self> {
        Self::mono_with(|| mono::Mono::attach(options))
    }

    #[cfg(feature = "mono")]
    fn mono_with(make: impl FnOnce() -> Result<mono::Mono>) -> Result<Self> {
        static RUNTIME: std::sync::Mutex<Option<Runtime>> = std::sync::Mutex::new(None);
        Self::get_or_init(&RUNTIME, || Ok(Arc::new(make()?)))
    }

    /// Returns the [`Runtime`] cached in `cell`, or builds one with `make`,
    /// stores it and returns it. Each backend keeps its own `cell`, so the two
    /// singletons are independent; a poisoned lock is recovered rather than
    /// propagated, since the stored handle is never left half-built.
    #[cfg(any(feature = "coreclr", feature = "mono"))]
    fn get_or_init(
        cell: &'static std::sync::Mutex<Option<Runtime>>,
        make: impl FnOnce() -> Result<Arc<dyn RuntimeBackend>>,
    ) -> Result<Self> {
        let mut runtime = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(runtime) = runtime.as_ref() {
            return Ok(runtime.clone());
        }
        let started = Runtime(make()?);
        *runtime = Some(started.clone());
        Ok(started)
    }

    /// Which runtime this is.
    pub fn backend(&self) -> Backend {
        self.0.backend()
    }

    /// Lets the calling thread run managed code. Needed for Mono on threads it
    /// didn't start. Binding calls do this automatically.
    ///
    /// CoreCLR attaches a thread by itself, but needs more of a signal stack than
    /// the 8 KiB Rust gives a thread to throw a `NullReferenceException`: without
    /// it, the process ends. This installs a larger one. Call it on a thread you
    /// started before it calls a method through a transmuted pointer and nothing
    /// else of this crate.
    ///
    /// The thread can then wait for anything without holding up a collection:
    /// it only counts as running managed code during a call made through this
    /// crate (see [`gc_safe_region`](crate::gc_safe_region)). Call a
    /// [`method_pointer`](Self::method_pointer) with [`call`](Self::call) or
    /// [`invoke`](Self::invoke), not through a transmuted function pointer,
    /// which tells Mono nothing.
    pub fn attach_thread(&self) {
        self.0.attach_thread()
    }

    /// Loads an assembly and makes it available to later loads by name.
    pub fn load_assembly(&self, path: impl AsRef<Path>) -> Result<()> {
        self.0.load_assembly(path.as_ref())
    }

    /// Loads an assembly from memory. `name` is its assembly name.
    pub fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.0.load_assembly_bytes(name, bytes)
    }

    /// Loads a module built or edited with hao, without writing it to disk.
    #[cfg(feature = "hao")]
    pub fn load_module(&self, module: &Module) -> Result<()> {
        let bytes = module
            .write()
            .map_err(|e| Error::Other(format!("could not write {}: {}", module.name(), e)))?;
        let name = match &module.assembly {
            Some(assembly) => assembly.get().name.clone(),
            None => module.name().trim_end_matches(".dll").to_string(),
        };
        self.load_assembly_bytes(&name, &bytes)
    }

    /// A native pointer to the static method `type_name::method` in `assembly`.
    ///
    /// On CoreCLR the method must be `[UnmanagedCallersOnly]`; for a method that
    /// isn't, use [`method_pointer`](Self::method_pointer) instead, which calls
    /// any method by JIT-compiling it. On Mono the returned thunk takes an extra
    /// trailing `*mut *mut c_void` exception argument.
    pub fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.0.function_pointer(assembly, type_name, method)
    }

    /// A native-callable pointer to a static method, whether or not it is
    /// `[UnmanagedCallersOnly]`. The method is JIT-compiled first, so IL patched
    /// before the assembly was loaded takes effect.
    ///
    /// The pointer uses the managed calling convention, which matches a plain
    /// `extern "C" fn(args) -> ret` for static methods with primitive and
    /// pointer arguments. Unlike [`function_pointer`](Self::function_pointer),
    /// it takes no trailing exception argument on either backend, so a managed
    /// exception crosses it as an unhandled error.
    pub fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.0.method_pointer(assembly, type_name, method)
    }

    /// Like [`method_pointer`](Self::method_pointer), but resolves the type
    /// from whichever `AssemblyLoadContext` actually loaded the assembly.
    ///
    /// Mono has no `AssemblyLoadContext`, so there it is identical to
    /// [`method_pointer`](Self::method_pointer).
    pub fn method_pointer_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.0
            .method_pointer_from_loaded(assembly, type_name, method)
    }

    /// Resolves a well-known corlib method to a native-callable pointer,
    /// deriving the type name, method name and overload arity from the
    /// [`WellKnownMethod`]
    /// vocabulary instead of raw strings.
    ///
    /// On CoreCLR the method is found in the loaded `System.Private.CoreLib`;
    /// on Mono it is found in `mono_get_corlib` (`mscorlib`).
    #[cfg(feature = "hao")]
    pub fn corlib_method_pointer(&self, method: WellKnownMethod) -> Result<*const c_void> {
        let (namespace, name) = method.declaring().full_name();
        self.0
            .corlib_method_pointer(namespace, name, method.method_name(), method.param_count())
    }

    /// Like [`method_pointer_from_loaded`](Self::method_pointer_from_loaded)
    /// but matches by parameter count, so it works with overloaded methods.
    pub fn find_method_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        self.0.find_method(assembly, type_name, method, param_count)
    }

    /// Like [`find_method_from_loaded`](Self::find_method_from_loaded), but
    /// also requires the first parameter's type, by full name (e.g.
    /// `"System.String"`), to tell apart overloads with the same parameter
    /// count, like `GD.Print(string)` and `GD.Print(params object[])`.
    ///
    /// C# aliases such as `int` are accepted.
    pub fn find_method_from_loaded_typed(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        first_param: &str,
    ) -> Result<*const c_void> {
        self.0.find_method_by_parameter_types(
            assembly,
            type_name,
            method,
            param_count,
            &[first_param],
        )
    }

    /// Like [`find_method_from_loaded`](Self::find_method_from_loaded), but
    /// picks the overload by its full parameter list: each entry of `params`
    /// is a parameter type's full name (e.g. `"UnityEngine.Texture"`), so
    /// overloads that differ in any parameter — not only the first — are told
    /// apart, like `Graphics.Blit(Texture, RenderTexture)` and
    /// `Blit(Texture, Material)`.
    ///
    /// C# aliases such as `int` are accepted on both backends.
    pub fn find_method_from_loaded_sig(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        params: &[&str],
    ) -> Result<*const c_void> {
        self.0.find_method_by_parameter_types(
            assembly,
            type_name,
            method,
            params.len() as i32,
            params,
        )
    }

    /// Resolves `type_name::method` (in a loaded `assembly`) to a
    /// [`MethodHandle`] for [`invoke_method`](Self::invoke_method): the
    /// overload with `param_count` parameters whose leading parameter types are
    /// `leading` (full names; empty matches by count alone).
    ///
    /// Mono only: on CoreCLR it returns [`Error::UnsupportedOnBackend`].
    pub fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading: &[&str],
    ) -> Result<MethodHandle> {
        self.0
            .method_handle(assembly, type_name, method, param_count, leading)
            .map(MethodHandle::new)
    }

    /// Resolves `method` (with `param_count` parameters) on `object`'s runtime
    /// class, or the nearest base class declaring it. Reaches methods of an
    /// instantiated generic type, which [`method_handle`](Self::method_handle)
    /// can't name.
    ///
    /// Mono only: on CoreCLR it returns [`Error::UnsupportedOnBackend`].
    ///
    /// # Safety
    /// `object` is the address of a live managed object.
    pub unsafe fn object_method(
        &self,
        object: usize,
        method: &str,
        param_count: i32,
    ) -> Result<MethodHandle> {
        self.0
            .object_method(object, method, param_count)
            .map(MethodHandle::new)
    }

    /// Calls `method` on `this` (0 for a static method) through the runtime's
    /// reflective invoke (see the [`invoke`](crate::invoke) module). Returns the result's
    /// address: a reference as is, a value type boxed (read it with
    /// [`unbox`](Self::unbox)), 0 for `void` or `null`. A thrown exception is
    /// [`Error::Managed`].
    ///
    /// Must run on a thread where the call is legal for the engine (Unity
    /// rendering and asset calls want the main thread). Mono only: on CoreCLR
    /// it returns [`Error::UnsupportedOnBackend`].
    ///
    /// # Safety
    /// `method` is a method of this runtime, `this` is 0 or the address of a
    /// live object the method can be called on, and `args` match the method's
    /// parameters in number and type (object arguments live objects).
    pub unsafe fn invoke_method(
        &self,
        method: MethodHandle,
        this: usize,
        args: &[InvokeArg<'_>],
    ) -> Result<usize> {
        self.0.invoke_method(method.as_raw(), this, args)
    }

    /// The address of a boxed value's data, e.g. the `Rect` inside the boxed
    /// return of [`invoke_method`](Self::invoke_method).
    ///
    /// Mono only: on CoreCLR it returns [`Error::UnsupportedOnBackend`].
    ///
    /// # Safety
    /// `boxed` is the address of a live boxed value.
    pub unsafe fn unbox(&self, boxed: usize) -> Result<usize> {
        self.0.unbox(boxed)
    }

    /// Allocates a zeroed `type_name` object without running a constructor;
    /// invoke one of its `.ctor`s on the result next. The address is a bare GC
    /// pointer: use it right away (see [`enumerate`](Self::enumerate)).
    ///
    /// Mono only: on CoreCLR it returns [`Error::UnsupportedOnBackend`].
    pub fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        self.0.new_object(assembly, type_name)
    }

    /// Calls a managed method pointer with up to six integer or pointer
    /// arguments, returning the raw integer return register. More than six
    /// arguments is [`Error::TooManyArguments`].
    ///
    /// On CoreCLR a thread outside managed code goes through a
    /// `[UnmanagedCallersOnly]` helper that makes the GC transition (attaching
    /// an unknown thread) and reports a managed exception as
    /// [`Error::Managed`]; a thread marked as inside managed code (see
    /// [`gc_mode`](crate::gc_mode)) calls the pointer directly. Mono always calls directly,
    /// with the thread counted as running managed code for the call (see
    /// [`gc_safe_region`](crate::gc_safe_region)).
    ///
    /// # Safety
    /// `ptr` must be a native-callable managed method taking `args.len()`
    /// integer or pointer arguments, and `args` must be valid for it (object
    /// arguments live objects of the right type).
    #[cfg(target_arch = "x86_64")]
    pub unsafe fn invoke(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        self.call_integers(ptr, args)
    }

    /// Like [`invoke`](Self::invoke) but returns `f64`.
    ///
    /// # Safety
    /// As for [`invoke`](Self::invoke), for a method returning a float.
    #[cfg(target_arch = "x86_64")]
    pub unsafe fn invoke_float(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        self.call_returning_f64(ptr, args)
    }

    /// Calls the managed method at `method` (a native pointer from
    /// [`method_pointer`](Self::method_pointer) and friends, as a `usize`) with a
    /// typed argument tuple, marshalling the arguments and return value.
    ///
    /// Unlike the raw [`invoke`](Self::invoke), which packs every argument into
    /// integer slots, this dispatches through a correctly typed `extern "C"`
    /// function, so `f32`/`f64` arguments are passed in floating-point registers
    /// and the return type can be any [`ClrAbi`] type. See the [`call`](crate::call)
    /// module for the marshalled types and their limits.
    ///
    /// ```no_run
    /// use hao_runtime::{Runtime, ClrObject};
    /// fn f(runtime: &Runtime, method: usize) -> hao_runtime::Result<()> {
    ///     // `method` is `static double Sum(int, double, float)`.
    ///     let sum: f64 = unsafe { runtime.call(method, (2i32, 3.5f64, 1.25f32)) }?;
    ///     let _ = sum;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Safety
    /// `method` must be a native-callable pointer to a managed method whose
    /// parameters and return pass exactly like `Args` and `R` (hao-runtime does
    /// not reflect the real signature here), exactly as for a transmuted
    /// [`method_pointer`](Self::method_pointer).
    ///
    /// On CoreCLR the thread must be in cooperative GC mode (see [`gc_mode`](crate::gc_mode)),
    /// unless the method neither allocates nor reaches a GC safepoint. A
    /// [`hook_method`](Self::hook_method) callback isn't; use a [`Binding`](crate::Binding) or
    /// [`invoke`](Self::invoke) there.
    pub unsafe fn call<Args: CallArgs, R: ClrAbi>(&self, method: usize, args: Args) -> Result<R> {
        // As it is on CoreCLR; on Mono the thread is attached and counted as
        // running managed code for the call.
        Ok(self.in_managed_code(|| unsafe { args.call::<R>(method) }))
    }

    /// Allocates a managed `System.String` holding `value` and returns its
    /// address as a [`ClrObject`], ready to pass to a typed [`call`](Self::call).
    ///
    /// The address is a bare GC pointer with the same "use before the next
    /// allocation or collection" contract as [`enumerate`](Self::enumerate);
    /// pass it into the call that needs it right away.
    pub fn new_managed_string(&self, value: &str) -> Result<ClrObject> {
        self.0.new_managed_string(value).map(ClrObject)
    }

    /// Reads a managed `System.String` at `object`'s address into a Rust
    /// [`String`], or `None` for the null reference.
    ///
    /// `object` must be a `System.String` returned from managed code (e.g. by a
    /// typed [`call`](Self::call)) and still live.
    pub fn read_managed_string(&self, object: ClrObject) -> Result<Option<String>> {
        if object.is_null() {
            return Ok(None);
        }
        // SAFETY: a `ClrObject` is made from a live object's address, and the
        // caller passes one that is a string.
        unsafe { memory::read_managed_string(object.0, self.backend()) }.map(Some)
    }

    /// Requests a no-GC region for the next `budget` bytes of managed
    /// allocation.  Returns `true` if the runtime agreed to suppress GC.
    ///
    /// Mono (SGen) has no `GC.TryStartNoGCRegion` equivalent, so this is an
    /// honest no-op there that always returns `false`.
    pub fn suppress_gc(&self, budget: i64) -> Result<bool> {
        self.0.suppress_gc(budget)
    }

    /// Ends a no-GC region started by [`suppress_gc`](Self::suppress_gc).
    ///
    /// A no-op on Mono, which has no no-GC-region to end (see
    /// [`suppress_gc`](Self::suppress_gc)).
    pub fn resume_gc(&self) -> Result<()> {
        self.0.resume_gc()
    }

    /// Warms [`enumerate`](Self::enumerate) so it does no lazy setup on the
    /// game thread.
    ///
    /// On CoreCLR this JIT-compiles and caches the `Hao.Loader::Enumerate`
    /// helper, and MUST be called off a cooperative-mode thread (e.g. at init).
    /// On Mono it resolves and caches the corlib enumerator methods; `enumerate`
    /// resolves them lazily too, so warming is only an optimisation there.
    pub fn warm_enumerate(&self) -> Result<()> {
        self.0.warm_enumerate()
    }

    /// Materializes any managed `IEnumerable` into the addresses of its
    /// elements, by calling a JIT-compiled `foreach` helper and reading the
    /// resulting `object[]`. This handles concrete types native code cannot
    /// read by hand — lazy iterators, LINQ chains, dictionary views.
    ///
    /// Call [`warm_enumerate`](Self::warm_enumerate) once off a cooperative-mode
    /// thread first. On CoreCLR the addresses are only good until the next
    /// collection, which a thread outside managed code (a Rust thread, a hook
    /// callback) doesn't hold up: read or use the elements promptly.
    ///
    /// On Mono the returned addresses are live `MonoObject*`s that SGen may move
    /// at the next GC (each step of the walk is a safepoint), so read or pin
    /// them before continuing — the same raw-pointer contract as the rest of the
    /// Mono backend.
    ///
    /// # Safety
    /// `obj` is 0 or the address of a live object implementing `IEnumerable`.
    pub unsafe fn enumerate(&self, obj: usize) -> Result<Vec<usize>> {
        self.0.enumerate(obj)
    }

    /// The .NET major version (e.g. 9) the runtime was started or attached
    /// with. `None` on Mono, where no CoreCLR framework version applies.
    pub fn dotnet_major(&self) -> Option<u16> {
        self.0.dotnet_major()
    }

    /// Returns all type full names from a loaded assembly.
    pub fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        self.0.type_names(assembly)
    }

    /// Returns all method names from a type in a loaded assembly.
    pub fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        self.0.method_names(assembly, type_name)
    }

    /// The byte offset of instance `field` within `type_name` (in a loaded
    /// `assembly`), for reading/writing the field at `object_address + offset`.
    ///
    /// On CoreCLR the field is looked up on the named type itself, so name the
    /// declaring class for an inherited field; a static field is an error.
    pub fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        self.0.field_offset(assembly, type_name, field)
    }
}
