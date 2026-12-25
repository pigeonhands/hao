//! By-name hooking of managed methods on CoreCLR.
//!
//! [`Runtime::hook_method`](crate::Runtime::hook_method) resolves a method by its
//! `Ns.Type::Method` name, finds its JIT-compiled native body, and installs an
//! inline hook with a typed closure. The closure receives the arguments (the
//! instance first for instance methods, as a [`ClrObject`](crate::ClrObject)) and
//! an [`Original`] for calling the method's original code.
//!
//! The patched method doesn't jump into Rust directly: that would leave a native
//! frame the GC can't see past, hiding the caller's references from it. It jumps
//! to a small managed method built for the hook, with the method's own signature,
//! which calls the closure the way a P/Invoke calls native code. So a callback
//! may allocate, call managed code, resolve bindings and take its time.
//!
//! [`Runtime::hook_method_raw`](crate::Runtime::hook_method_raw) installs a
//! hand-written detour with nothing in between, and none of that safety.
//!
//! Unlike the pre-load IL rewrite (`rewrite::patch_call`, or the `hook_managed`
//! example, which edit a method's IL before it is ever JIT-compiled), this hooks
//! a method that is *already compiled*, so it works on methods an app loaded
//! itself.
//!
//! A hook made with another library, or with types known only as it runs, jumps
//! to a [`managed_detour`](crate::Runtime::managed_detour) for the same safety.
//! A hook made with another library, at the address of a method's code, needs
//! [`Runtime::keep_compiled_code`](crate::Runtime::keep_compiled_code) to stay
//! in use when the method is called often.
//!
//! # Limits
//!
//! - A caller the JIT inlined the method into doesn't run the hook.
//! - A method whose code is shorter than the 5-byte patch can't be hooked, which
//!   is an error. Nor can one whose code can't be found.
//! - While hooked, a method isn't recompiled by tiered compilation, which would
//!   replace the code the patch is in: a method hooked early keeps its
//!   unoptimized code. This works by hooking the JIT (.NET 8 or newer); where that
//!   isn't possible, a warning is logged and the hook stops running when its
//!   method is recompiled, unless the runtime was started without
//!   [`tiered_compilation`](crate::CoreClrOptions::tiered_compilation).
//! - A hardware fault in the first instructions of the original, such as a null
//!   instance being dereferenced there, crashes instead of throwing
//!   `NullReferenceException`: those instructions run from the hook's memory.
//!
//! x86-64 + `coreclr` only.

mod body;
mod callback;
mod find_target;
mod kept_code;
pub mod managed_detour;
mod recompilation;
mod signature;

use std::{ffi::c_void, ptr::NonNull, sync::OnceLock};

pub use callback::{HookCallback, Original};
pub(crate) use kept_code::method_of_code;
pub use kept_code::KeptCode;
pub use managed_detour::{CallOutcome, HookedCall, ManagedDetour};

use crate::{
    call::{CallArgs, ClrAbi, ClrValue},
    coreclr::{wide, CoreClr},
    Error, Result, Runtime,
};
use find_target::{Find, Handles, Prepare};
use managed_detour::passed::HookedSignature;
use recompilation::KeepCode;

/// An applied method hook. Dropping it leaves the hook in place; call
/// [`remove`](Self::remove) to restore the method's original code.
pub struct MethodHook {
    hook: hooking::TrampolineHook<'static>,
    /// Never dropped with the hook in place.
    keep_code: std::mem::ManuallyDrop<KeepCode>,
}

impl MethodHook {
    /// Removes the hook, so calls run the method's original code again.
    pub fn remove(mut self) -> Result<()> {
        unsafe { self.hook.remove_hook() }
            .map_err(|e| Error::Other(format!("removing hook: {e:?}")))?;
        drop(std::mem::ManuallyDrop::into_inner(self.keep_code));
        Ok(())
    }
}

/// The `Hao.HookTargets` entry points, loaded by the first hook.
pub(crate) struct TargetLookup {
    find: Find,
    prepare: Prepare,
}

impl TargetLookup {
    fn load(clr: &CoreClr) -> Result<Self> {
        clr.load_assembly_bytes(&find_target::assembly(clr.major())?)?;
        let entry = |name| clr.function_pointer(find_target::ASSEMBLY, find_target::CLASS, name);
        // SAFETY: the types are these methods' signatures.
        unsafe {
            Ok(Self {
                find: std::mem::transmute::<*const std::ffi::c_void, Find>(entry("Find")?),
                prepare: std::mem::transmute::<*const std::ffi::c_void, Prepare>(entry("Prepare")?),
            })
        }
    }

    /// The loaded lookup kept in `cell`.
    fn get<'a>(cell: &'a OnceLock<Self>, clr: &CoreClr) -> Result<&'a Self> {
        static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        if let Some(lookup) = cell.get() {
            return Ok(lookup);
        }
        let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lookup) = cell.get() {
            return Ok(lookup);
        }
        let lookup = Self::load(clr)?;
        recompilation::watch_jit(clr.major(), |expect_compilation| {
            let method = lookup.find(
                find_target::ASSEMBLY,
                find_target::CLASS,
                find_target::NEVER_CALLED,
            )?;
            expect_compilation(method.method);
            unsafe { (lookup.prepare)(method.method) };
            Ok(())
        });
        Ok(cell.get_or_init(|| lookup))
    }
}

impl TargetLookup {
    /// The handles of a method, or [`Error::NotFound`].
    fn find(&self, assembly: &str, type_name: &str, method: &str) -> Result<Handles> {
        let mut handles = Handles::default();
        let (type_w, assembly_w, method_w) = (wide(type_name), wide(assembly), wide(method));
        let found = unsafe {
            (self.find)(
                type_w.as_ptr(),
                assembly_w.as_ptr(),
                method_w.as_ptr(),
                &mut handles,
            )
        };
        if found == 0 {
            return Err(Error::NotFound(format!(
                "method {type_name}::{method} in assembly \"{assembly}\" \
                 (it must be the only one of that name)"
            )));
        }
        Ok(handles)
    }
}

/// A method found by name, not necessarily compiled yet.
struct Target<'a> {
    lookup: &'a TargetLookup,
    handles: Handles,
    /// `type::method`.
    name: String,
}

impl<'a> Target<'a> {
    fn find(clr: &'a CoreClr, assembly: &str, type_name: &str, method: &str) -> Result<Self> {
        let lookup = TargetLookup::get(clr.hook_targets(), clr)?;
        let name = format!("{type_name}::{method}");
        let handles = lookup.find(assembly, type_name, method)?;
        Ok(Self {
            lookup,
            handles,
            name,
        })
    }

    /// How the runtime passes the method's arguments and result.
    fn signature(&self, clr: &CoreClr) -> Result<HookedSignature> {
        // SAFETY: the handles came from the runtime just now.
        let method =
            unsafe { clr.describe_method(self.handles.method, self.handles.declaring_type) }?
                .ok_or_else(|| Error::Other("it can't be described".to_owned()))?;
        HookedSignature::read(clr, &method)
    }

    /// Compiles the method if needed and returns the address of its code, which
    /// it keeps while the [`KeepCode`] lives.
    fn compiled_body(&self) -> Result<(usize, KeepCode)> {
        let keep_code = KeepCode::of(self.handles.method);
        // SAFETY: the handle came from the runtime just now.
        let entry = unsafe { (self.lookup.prepare)(self.handles.method) } as usize;
        if entry == 0 {
            return Err(Error::Other(format!(
                "{} could not be compiled (is it abstract, or a generic definition?)",
                self.name
            )));
        }
        // SAFETY: as above, and `entry` is that method's.
        let body = unsafe { body::find(entry, self.handles) }.ok_or_else(|| {
            Error::Other(format!(
                "could not find the compiled code of {}; a hook would never run",
                self.name
            ))
        })?;
        Ok((body, keep_code))
    }

    /// A hook on the method's code at `body`. The runtime maps writable views
    /// of its code pages itself, which come and go; the patch is written
    /// through a view of the hook's own.
    fn create_hook(
        &self,
        body: usize,
        destination: *mut u8,
    ) -> Result<hooking::TrampolineHook<'static>> {
        let invalid = |address: usize| {
            Error::Other(format!(
                "creating hook for {}: {address:#x} is not a code address",
                self.name
            ))
        };
        let target = NonNull::new(body as *mut c_void).ok_or_else(|| invalid(body))?;
        let destination = NonNull::new(destination.cast::<c_void>())
            .ok_or_else(|| invalid(destination as usize))?;
        unsafe { hooking::TrampolineHook::create(target, destination) }
            .map_err(|e| Error::Other(format!("creating hook for {}: {e:?}", self.name)))
    }

    fn apply(
        &self,
        mut hook: hooking::TrampolineHook<'static>,
        keep_code: KeepCode,
    ) -> Result<MethodHook> {
        unsafe { hook.apply_hook() }
            .map_err(|e| Error::Other(format!("applying hook for {}: {e:?}", self.name)))?;
        tracing::debug!("hooked {} at {:p}", self.name, hook.target());
        Ok(MethodHook {
            hook,
            keep_code: std::mem::ManuallyDrop::new(keep_code),
        })
    }
}

impl Runtime {
    /// Hooks `type_name::method` with `callback`: compiles the method if it
    /// hasn't been, and patches its native code.
    ///
    /// The callback receives the method's arguments (the instance first for
    /// instance methods) and an [`Original`] for calling the original code.
    /// `method` must be a unique name on the type (no overloads). The closure's
    /// argument and return types are checked against the method's own; an object
    /// can be a [`ClrObject`](crate::ClrObject) or its address as a `usize`, a
    /// `ref` parameter is a pointer, and a struct is a pointer to a copy. In a
    /// struct with an object in it, that object's address is right until the
    /// callback calls managed code; write only an object of the same kind there.
    ///
    /// # Errors
    /// When the method isn't found, its signature doesn't match the closure's or
    /// can't be passed on (it returns a struct, say), or its compiled code can't
    /// be found or patched.
    ///
    /// ```no_run
    /// use hao_runtime::{Runtime, hook::Original};
    /// fn f(runtime: &Runtime) -> hao_runtime::Result<()> {
    ///     let _hook = runtime.hook_method(
    ///         "Game", "Game.Player", "TakeDamage",
    ///         |health: i32, amount: i32, original: Original<_, i32>| {
    ///             original.call((health, amount / 4))
    ///         },
    ///     )?;
    ///     Ok(())
    /// }
    /// ```
    pub fn hook_method<Args, R, F>(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        callback: F,
    ) -> Result<MethodHook>
    where
        Args: CallArgs,
        R: ClrAbi,
        F: HookCallback<Args, R>,
    {
        let clr = self.hookable_runtime()?;
        let target = Target::find(clr, assembly, type_name, method)?;
        let refused = |why: &dyn std::fmt::Display| {
            Error::Other(format!("can't hook {}: {why}", target.name))
        };
        let signature = target.signature(clr).map_err(|e| refused(&e))?;
        signature::check(&signature, &Args::values(), ClrValue::of::<R>())
            .map_err(|e| refused(&e))?;

        // Find the code before anything is loaded for it.
        let (body, keep_code) = target.compiled_body()?;
        // SAFETY: the closure's types were checked just now.
        let call = move |call: &mut HookedCall<'_>| unsafe { callback::run(&callback, call) };
        // Dropped with the callback on a failure before the hook is applied.
        let detour = self.detour_for(clr, &target.name, signature, Box::new(call))?;
        let hook = target.create_hook(body, detour.entry().as_ptr().cast())?;
        // SAFETY: it is the way to the code of the method that was described.
        unsafe { detour.store_original(hook.original_function()) };
        let hook = target.apply(hook, keep_code)?;
        // The patched method reaches the detour from here on.
        detour.keep();
        Ok(hook)
    }

    /// Like [`hook_method`](Self::hook_method) but installs a hand-written
    /// `extern "C"` detour, which the method jumps to directly. Inside it,
    /// [`hooking::original_function_ptr`] gives the pointer to the original code.
    ///
    /// # Safety
    /// `detour` must be an `extern "C"` function with exactly the method's
    /// signature (the instance first, as a pointer, for instance methods), which
    /// is not checked.
    ///
    /// The detour runs in cooperative GC mode, in a native frame the GC can't see
    /// past. Until it returns or calls the original as its last act, it must not
    /// do anything that can start or wait for a garbage collection: no managed
    /// calls that allocate, no blocking. The references its callers hold would not
    /// be updated. Mark it with
    /// [`CooperativeScope::enter`](crate::gc_mode::CooperativeScope::enter) before
    /// making any binding call.
    pub unsafe fn hook_method_raw(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        detour: *mut u8,
    ) -> Result<MethodHook> {
        let clr = self.hookable_runtime()?;
        let target = Target::find(clr, assembly, type_name, method)?;
        let (body, keep_code) = target.compiled_body()?;
        target.apply(target.create_hook(body, detour)?, keep_code)
    }

    fn hookable_runtime(&self) -> Result<&CoreClr> {
        self.0.as_coreclr().ok_or(Error::UnsupportedOnBackend {
            backend: self.backend(),
            op: "hook_method",
        })
    }
}
