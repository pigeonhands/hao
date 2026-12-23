//! What a hook on a compiled method jumps to, for a hook made with a library
//! of your own on a method known by its code.
//!
//! A method patched to jump straight to native code leaves a native frame on
//! the stack that the collector can't see past: a collection during the hook
//! misses every reference its callers hold (see [`gc_mode`](crate::gc_mode)).
//! [`Runtime::managed_detour`] makes a small managed method to jump to
//! instead. It has the hooked method's signature, which is asked of the
//! runtime, and calls a Rust closure as a P/Invoke does. So the closure may
//! call managed code, resolve methods and take its time.
//!
//! ```no_run
//! # #[cfg(target_arch = "x86_64")]
//! # mod example {
//! use std::ptr::NonNull;
//!
//! use hao_runtime::{hook::CallOutcome, jit, OriginalArgument, Runtime};
//! use native::Value;
//!
//! /// Halves what `static int Game.Player.TakeDamage(int health, int amount)` takes.
//! fn halve_damage(runtime: &Runtime) -> Result<(), Box<dyn std::error::Error>> {
//!     let entry = runtime.method_pointer("Game", "Game.Player", "TakeDamage")? as usize;
//!     // SAFETY: a method's entry point.
//!     let code = || unsafe { jit::resolve_jit_body(entry) };
//!     // The method keeps the code the hook is in.
//!     let kept = runtime.keep_compiled_code(code()?)?;
//!     let code = code()?;
//!
//!     let detour = runtime.managed_detour(code, |call| {
//!         if let Value::I32(amount) = call.argument(1) {
//!             let half = OriginalArgument::Value(Value::I32(amount / 2));
//!             call.set_argument(1, &half).expect("the argument is an int");
//!         }
//!         CallOutcome::Resume
//!     })?;
//!     let target = NonNull::new(code as *mut _).ok_or("no code")?;
//!     // SAFETY: the detour has the signature of the method with that code.
//!     let mut hook = unsafe { hooking::Hook::create(target, detour.entry()) }?;
//!     // SAFETY: the hook's way to the original code.
//!     unsafe { detour.set_original(hook.original_function()) };
//!     unsafe { hook.apply_hook() }?;
//!     // Both for as long as the process runs.
//!     std::mem::forget((hook, kept));
//!     Ok(())
//! }
//! # }
//! ```
//!
//! # Which methods
//!
//! Any that [`Runtime::native_signature`] describes: with any number of
//! arguments, and taking and returning structs. The detour declares a copy of
//! each struct, as the assembly it is in can't name the original. The runtime
//! is then asked how it passes the copy, and a method for which that isn't
//! exactly how it passes the original is an error. CoreCLR on x86-64 only:
//! Mono's collector scans the stack for anything that looks like a reference,
//! and needs none of this.

mod assembly;
pub(super) mod passed;
mod struct_copy;

use std::{
    ffi::c_void,
    marker::PhantomData,
    ptr::NonNull,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        OnceLock,
    },
};

use native::{Signature, Type, Value};

use crate::{
    coreclr::{describe_thrown, CharT, CoreClr},
    object_handle::shared::free_pending_handles_in_passing,
    CaughtException, Error, ObjectHandle, OriginalArgument, OriginalOutcome, OriginalResult,
    Result, Runtime,
};
use assembly::outcome;
use passed::{HookedSignature, Passed};

/// `CallOriginal(code, arguments, result, returned, exception, thrown)`.
type CallOriginal = unsafe extern "system" fn(
    usize,
    *const *mut c_void,
    *mut c_void,
    *mut usize,
    *mut isize,
    *mut *mut CharT,
);
/// `StoreObject(slot, handle)`.
type StoreObject = unsafe extern "system" fn(*mut c_void, isize);

type Callback = dyn Fn(&mut HookedCall<'_>) -> CallOutcome + Send + Sync;

/// What becomes of a hooked call once the callback has returned.
#[derive(Debug)]
pub enum CallOutcome {
    /// The original runs, with the arguments as they now are, and the caller
    /// gets what it returns or throws. Nothing native is on the stack then.
    Resume,
    /// The caller gets this value, of the method's return type
    /// ([`Value::Void`] for none), and the original doesn't run. An object
    /// can be given by its address, a [`Value::Ptr`], where something holds
    /// it in place: it is one of the arguments, say. A struct with an object
    /// in it can't be given.
    Return(Value),
    /// The caller gets the object behind this handle.
    ReturnObject(ObjectHandle),
    /// The caller gets what [`HookedCall::call_original`] returned last,
    /// which stayed where the collector keeps it up to date.
    ReturnOriginal,
    /// The caller catches this exception.
    Throw(CaughtException),
}

/// The detour's frame, as the managed side declares it. An address for each
/// argument follows.
#[repr(C)]
pub(super) struct Frame {
    result: *mut c_void,
    returned: *mut usize,
    handle: isize,
}

/// What a detour passes its callback. Leaked once the detour is in use: it
/// can still be running, or be called, after its hook is removed.
struct Context {
    /// The hooked method, for logs.
    name: String,
    callback: Box<Callback>,
    runtime: Runtime,
    signature: HookedSignature,
    /// The way to the hooked method's own code, 0 until it is known.
    original: AtomicUsize,
    helpers: OnceLock<Helpers>,
}

struct Helpers {
    call_original: CallOriginal,
    store_object: StoreObject,
}

/// A managed method made for a hook to jump to, from
/// [`Runtime::managed_detour`]. Dropped before it is given its
/// [original](Self::set_original), it drops its callback, and must not be
/// jumped to.
#[must_use = "a hook has to be made to its entry"]
pub struct ManagedDetour {
    entry: NonNull<c_void>,
    context: Box<Context>,
}

impl std::fmt::Debug for ManagedDetour {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedDetour")
            .field("entry", &self.entry)
            .field("signature", &self.context.signature.native)
            .finish_non_exhaustive()
    }
}

impl ManagedDetour {
    /// Where the hooked method has to jump, with its arguments and stack as
    /// they were when it was called.
    pub fn entry(&self) -> NonNull<c_void> {
        self.entry
    }

    /// Tells the detour the way to the hooked method's own code, past the
    /// hook, and puts it in use: call this before the hook is applied. The
    /// callback is then kept for the life of the process, as a thread can be
    /// in the detour after the hook is removed.
    ///
    /// # Safety
    /// `original` runs the method that the detour was made for, and the
    /// callback replaces its arguments and result only with values that are
    /// valid for them.
    pub unsafe fn set_original(self, original: NonNull<c_void>) {
        // SAFETY: the caller's contract.
        unsafe { self.store_original(original) };
        self.keep();
    }

    /// [`set_original`](Self::set_original) without putting it in use.
    ///
    /// # Safety
    /// As for `set_original`.
    pub(super) unsafe fn store_original(&self, original: NonNull<c_void>) {
        self.context
            .original
            .store(original.as_ptr() as usize, Ordering::Release);
    }

    /// Keeps the callback from now on.
    pub(super) fn keep(self) {
        Box::leak(self.context);
    }
}

/// A call of a hooked method, as its detour's callback sees it.
///
/// The arguments are the instance first, for an instance method, and then the
/// declared ones. It can't leave its thread or its callback.
pub struct HookedCall<'a> {
    context: &'a Context,
    frame: *mut Frame,
    _thread_bound: PhantomData<*const ()>,
}

/// A [`HookedCall`] with nothing holding it to its callback.
pub(super) struct RunningCall {
    context: *const Context,
    frame: *mut Frame,
}

impl RunningCall {
    /// # Safety
    /// The callback it was taken in is running.
    pub(super) unsafe fn get(&self) -> HookedCall<'_> {
        HookedCall {
            // SAFETY: the context of a detour in use is never freed.
            context: unsafe { &*self.context },
            frame: self.frame,
            _thread_bound: PhantomData,
        }
    }
}

impl std::fmt::Debug for HookedCall<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookedCall")
            .field("signature", self.signature())
            .finish_non_exhaustive()
    }
}

impl HookedCall<'_> {
    /// The method's signature: an object, a `ref` and a pointer are all a
    /// [`Type::Pointer`] in it.
    pub fn signature(&self) -> &Signature {
        &self.context.signature.native
    }

    /// Whether argument `index` is an object.
    ///
    /// # Panics
    /// When there is no argument `index`.
    pub fn is_object(&self, index: usize) -> bool {
        matches!(self.context.signature.args[index], Passed::Object)
    }

    /// Whether the method returns an object.
    pub fn returns_object(&self) -> bool {
        matches!(self.context.signature.returns, Passed::Object)
    }

    pub(super) fn arguments(&self) -> &[Passed] {
        &self.context.signature.args
    }

    pub(super) fn running(&self) -> RunningCall {
        RunningCall {
            context: self.context,
            frame: self.frame,
        }
    }

    /// Argument `index` in the low bytes of a slot, a struct as its address.
    pub(super) fn argument_slot(&self, index: usize) -> u64 {
        let address = self.argument_address(index);
        // SAFETY: a value passed that way is there.
        unsafe { read_slot(&self.arguments()[index], address) }
    }

    /// What the original returned, not a struct, in the low bytes of a slot.
    pub(super) fn result_slot(&self) -> u64 {
        match &self.context.signature.returns {
            Passed::Object => self.returned_object() as u64,
            // SAFETY: the detour's result is there.
            passed => unsafe { read_slot(passed, (*self.frame).result) },
        }
    }

    /// Makes the value in the low bytes of `slot` what
    /// [`CallOutcome::ReturnOriginal`] returns. The method returns no struct.
    pub(super) fn set_result_slot(&mut self, slot: u64) {
        let returns = &self.context.signature.returns;
        // SAFETY: the detour's locals, of these sizes.
        unsafe {
            match returns {
                Passed::Nothing => {}
                Passed::Object => *(*self.frame).returned = slot as usize,
                Passed::Boolean
                | Passed::Primitive(_)
                | Passed::ByRef
                | Passed::Pointer
                | Passed::Struct(_) => std::ptr::copy_nonoverlapping(
                    (&raw const slot).cast::<u8>(),
                    (*self.frame).result.cast(),
                    returns.slot_size(),
                ),
            }
        }
    }

    /// Where argument `index` is: an object's or a `ref`'s own address is
    /// what is there.
    pub(super) fn argument_address(&self, index: usize) -> *mut c_void {
        assert!(
            index < self.context.signature.args.len(),
            "argument {index} of a method with {}",
            self.context.signature.args.len()
        );
        // SAFETY: the detour's frame has an address for each argument.
        unsafe { *self.argument_addresses().add(index) }
    }

    fn argument_addresses(&self) -> *const *mut c_void {
        // SAFETY: they follow the frame.
        unsafe { self.frame.add(1).cast() }
    }

    /// Argument `index`, as it now is.
    ///
    /// An object is its address, which stays its address until the callback
    /// returns or replaces the argument. What a `ref` points to stays in
    /// place too. An object *in* a struct does not: its address is out of
    /// date once the collector has run.
    ///
    /// # Panics
    /// When there is no argument `index`.
    pub fn argument(&self, index: usize) -> Value {
        let address = self.argument_address(index);
        // SAFETY: a value of that type is there.
        unsafe { Value::read(&self.signature().args()[index], address) }
    }

    /// Replaces argument `index`, for the original.
    ///
    /// # Errors
    /// When the value isn't of the argument's type, and for a struct with an
    /// object in it, whose bytes the collector can't keep up to date.
    ///
    /// # Panics
    /// When there is no argument `index`.
    pub fn set_argument(&mut self, index: usize, value: &OriginalArgument<'_>) -> Result<()> {
        let address = self.argument_address(index);
        let passed = &self.context.signature.args[index];
        let ty = &self.signature().args()[index];
        let refused = |why: &str| {
            Err(Error::Other(format!(
                "argument {index} is a {ty}, and can't be replaced by {value:?}{why}"
            )))
        };
        match (value, passed) {
            (OriginalArgument::Object(handle), Passed::Object) => {
                if handle.is_null() {
                    // SAFETY: the pinned local of an object, which `null` is.
                    unsafe { address.cast::<usize>().write(0) };
                } else {
                    // SAFETY: the pinned local, and a live handle.
                    unsafe { (self.helpers().store_object)(address, handle.as_raw()) };
                }
                Ok(())
            }
            (OriginalArgument::Object(_), _) => refused(""),
            (OriginalArgument::Value(_), passed) if passed.is_struct_with_references() => {
                refused(": it holds references")
            }
            (OriginalArgument::Value(value), _) if value.ty() == *ty => {
                // SAFETY: a value of that type is there.
                unsafe { value.write_to(address) };
                Ok(())
            }
            (OriginalArgument::Value(_), _) => refused(""),
        }
    }

    /// Runs the original now, with the arguments as they now are, and gives
    /// what it returned or threw. It can run any number of times.
    ///
    /// A returned struct is a copy: an object in it is out of date once the
    /// collector has run.
    ///
    /// The method's caller learns nothing of this. For it to get the result,
    /// the callback returns [`CallOutcome::ReturnOriginal`], or
    /// [`CallOutcome::Throw`] with the exception.
    ///
    /// # Errors
    /// When the object it returned can't be given a handle. The method has
    /// run then.
    pub fn call_original(&mut self) -> Result<OriginalOutcome> {
        free_pending_handles_in_passing();
        // SAFETY: the frame's addresses are of values of the method's types.
        if let Err(caught) = unsafe { self.call_original_with(self.argument_addresses()) } {
            return Ok(OriginalOutcome::Threw(caught));
        }
        let result = if self.returns_object() {
            // SAFETY: the detour's pinned local holds the object there.
            let object = unsafe {
                ObjectHandle::from_object_address(&self.context.runtime, self.returned_object())
            }?;
            OriginalResult::Object(object)
        } else {
            OriginalResult::Value(match self.signature().ret() {
                Type::Void => Value::Void,
                // SAFETY: the original's result was written there.
                ty => unsafe { Value::read(ty, (*self.frame).result) },
            })
        };
        Ok(OriginalOutcome::Returned(result))
    }

    /// Runs the original with the values at `arguments`, leaving its result
    /// in the frame, or gives what it threw.
    ///
    /// # Safety
    /// `arguments` points at the address of a value for each argument.
    pub(super) unsafe fn call_original_with(
        &self,
        arguments: *const *mut c_void,
    ) -> std::result::Result<(), CaughtException> {
        let mut exception = 0;
        let mut thrown = std::ptr::null_mut();
        // SAFETY: the code is that of the method the helper was made for, and
        // the frame's addresses are of the detour's running locals.
        unsafe {
            (self.helpers().call_original)(
                self.context.original.load(Ordering::Acquire),
                arguments,
                (*self.frame).result,
                (*self.frame).returned,
                &mut exception,
                &mut thrown,
            );
        }
        if exception == 0 {
            return Ok(());
        }
        let (type_name, message) = describe_thrown(0, thrown);
        Err(CaughtException {
            // SAFETY: made for this call alone.
            exception: unsafe { ObjectHandle::from_raw(&self.context.runtime, exception) },
            type_name,
            message,
        })
    }

    /// The address of the object in the frame's pinned local.
    pub(super) fn returned_object(&self) -> usize {
        // SAFETY: the running detour's local.
        unsafe { *(*self.frame).returned }
    }

    fn helpers(&self) -> &Helpers {
        self.context
            .helpers
            .get()
            .expect("set before the detour's entry was given out")
    }

    /// Leaves what `outcome` needs in the frame, and says what the detour
    /// does.
    fn settle(&mut self, outcome: CallOutcome) -> i32 {
        // SAFETY (each access): the running detour's frame, whose addresses
        // are of its locals.
        match outcome {
            CallOutcome::Resume => outcome::RESUME,
            CallOutcome::ReturnOriginal => outcome::RETURN,
            CallOutcome::ReturnObject(handle) if self.returns_object() => {
                if handle.is_null() {
                    unsafe { *(*self.frame).returned = 0 };
                    return outcome::RETURN;
                }
                unsafe { (*self.frame).handle = handle.into_raw() };
                outcome::RETURN_HANDLE
            }
            CallOutcome::Return(value)
                if value.ty() == *self.signature().ret()
                    && !self.context.signature.returns.is_struct_with_references() =>
            {
                match (&self.context.signature.returns, value) {
                    (Passed::Nothing, _) => {}
                    (Passed::Object, Value::Ptr(object)) => {
                        unsafe { *(*self.frame).returned = object as usize };
                    }
                    (_, value) => unsafe { value.write_to((*self.frame).result) },
                }
                outcome::RETURN
            }
            CallOutcome::Throw(caught) if !caught.exception.is_null() => {
                unsafe { (*self.frame).handle = caught.exception.into_raw() };
                outcome::THROW
            }
            other => {
                tracing::error!(
                    "hao-runtime: the hook callback for {} answered {other:?}, and the method's \
                     signature is {}; running the original",
                    self.context.name,
                    self.signature()
                );
                outcome::RESUME
            }
        }
    }
}

/// The value at `address` in the low bytes of a slot, a struct as `address`.
///
/// # Safety
/// A value that is `passed` is there, if any is.
unsafe fn read_slot(passed: &Passed, address: *const c_void) -> u64 {
    let mut slot = 0u64;
    match passed {
        Passed::Nothing => {}
        // Managed code takes any other byte for true as well.
        Passed::Boolean => slot = u64::from(unsafe { *address.cast::<u8>() } != 0),
        Passed::Struct(_) => slot = address as u64,
        Passed::Primitive(_) | Passed::Object | Passed::ByRef | Passed::Pointer => unsafe {
            std::ptr::copy_nonoverlapping(
                address.cast::<u8>(),
                (&raw mut slot).cast(),
                passed.slot_size(),
            );
        },
    }
    slot
}

/// What every detour calls.
unsafe extern "C" fn run_callback(context: *const Context, frame: *mut Frame) -> i32 {
    // SAFETY: the detour was built with the address of its leaked context.
    let context = unsafe { &*context };
    // The detour's unmanaged call left cooperative mode, whatever a raw
    // detour further up this thread's stack had marked.
    let _preemptive = crate::gc_mode::PreemptiveScope::enter();
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut call = HookedCall {
            context,
            frame,
            _thread_bound: PhantomData,
        };
        let outcome = (context.callback)(&mut call);
        call.settle(outcome)
    }));
    answer.unwrap_or_else(|_| {
        tracing::error!(
            "hao-runtime: the hook callback for {} panicked; running the original",
            context.name
        );
        outcome::RESUME
    })
}

impl Runtime {
    /// Makes a managed method for a hook on the method with compiled code at
    /// `code` to jump to, which calls `callback` for each call. See the
    /// [module docs](self).
    ///
    /// `callback` runs outside managed code, in preemptive GC mode (see
    /// [`gc_mode`](crate::gc_mode)), so it can call managed code and block. If
    /// it panics, the panic is logged and the original runs.
    ///
    /// The method keeps the code it has only while something says so: see
    /// [`keep_compiled_code`](Self::keep_compiled_code).
    ///
    /// # Errors
    /// When [`native_signature`](Self::native_signature) doesn't describe the
    /// method, when no copy of a struct it takes or returns is passed as the
    /// original is, and on Mono.
    pub fn managed_detour(
        &self,
        code: usize,
        callback: impl Fn(&mut HookedCall<'_>) -> CallOutcome + Send + Sync + 'static,
    ) -> Result<ManagedDetour> {
        let clr = self.0.as_coreclr().ok_or(Error::UnsupportedOnBackend {
            backend: self.backend(),
            op: "managed_detour",
        })?;
        let make = || {
            let signature = HookedSignature::read(clr, &clr.describe_method_of_code(code)?)?;
            let name = format!("the method with code at {code:#x}");
            self.detour_for(clr, &name, signature, Box::new(callback))
        };
        // From inside a raw detour: an assembly is loaded.
        if crate::gc_mode::is_cooperative() {
            self.in_gc_safe_region(make)?
        } else {
            make()
        }
    }

    pub(super) fn detour_for(
        &self,
        clr: &CoreClr,
        method: &str,
        signature: HookedSignature,
        callback: Box<Callback>,
    ) -> Result<ManagedDetour> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let context = Box::new(Context {
            name: method.to_owned(),
            callback,
            runtime: self.clone(),
            signature,
            original: AtomicUsize::new(0),
            helpers: OnceLock::new(),
        });
        // Where `load_assembly_bytes` takes it, an assembly is there for good.
        let name = format!("Hao.HookDetour.{}", MADE.fetch_add(1, Ordering::Relaxed));
        let addresses = assembly::Addresses {
            callback: run_callback as *const () as usize,
            context: std::ptr::from_ref(&*context) as usize,
            original: context.original.as_ptr() as usize,
        };
        clr.load_assembly_bytes(&assembly::assembly(
            clr.major(),
            &name,
            &context.signature,
            &addresses,
        )?)?;
        let declared = context.signature.args.len() - usize::from(context.signature.has_this);
        let entry = clr.find_method_from_loaded(
            &name,
            assembly::CLASS,
            assembly::DETOUR,
            declared as i32,
            &[],
        )?;
        let made = HookedSignature::read(clr, &clr.describe_method_of_code(entry as usize)?)?;
        if let Some(what) = context.signature.difference(&made) {
            return Err(Error::Other(format!(
                "{method} can't be hooked: the runtime passes {what} in a way no copy of the \
                 type is passed"
            )));
        }
        let helper = |method| clr.function_pointer(&name, assembly::CLASS, method);
        // SAFETY: the types are these methods' signatures.
        let helpers = unsafe {
            Helpers {
                call_original: std::mem::transmute::<*const c_void, CallOriginal>(helper(
                    assembly::CALL_ORIGINAL,
                )?),
                store_object: std::mem::transmute::<*const c_void, StoreObject>(helper(
                    assembly::STORE_OBJECT,
                )?),
            }
        };
        let _ = context.helpers.set(helpers);
        let entry = NonNull::new(entry.cast_mut())
            .ok_or_else(|| Error::Other("a hook's detour has no code".to_owned()))?;
        Ok(ManagedDetour { entry, context })
    }
}
