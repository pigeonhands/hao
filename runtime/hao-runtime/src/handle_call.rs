//! Calls whose arguments mix GC handles, integers and floats in any order.
//!
//! [`Runtime::call_on_handle`] takes one object from a handle, as the first
//! argument. [`Runtime::call_with_handles`] takes any argument from one: each
//! [`HandleCallArgument::Handle`] is turned into its object inside managed
//! code, straight into the call, so no object address is ever held by native
//! code. Integers, `float`s and `double`s go where the method's signature
//! puts them, and the result comes back as the [`HandleCallResultKind`] asked
//! for: nothing, an integer, a float, a copied string or a new handle.
//!
//! ```no_run
//! use hao_runtime::{
//!     HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Result, Runtime,
//! };
//!
//! /// `static Node Game.Scene::Attach(Node parent, int slot, Node child, double weight)`.
//! fn attach(
//!     runtime: &Runtime,
//!     parent: &ObjectHandle,
//!     child: &ObjectHandle,
//! ) -> Result<Option<ObjectHandle>> {
//!     let attach = runtime.method_pointer("Game", "Game.Scene", "Attach")? as usize;
//!     let arguments = [
//!         HandleCallArgument::Handle(parent),
//!         HandleCallArgument::Integer(3),
//!         HandleCallArgument::Handle(child),
//!         HandleCallArgument::Float64(0.5),
//!     ];
//!     // SAFETY: `Attach` takes these four arguments and returns an object.
//!     let attached =
//!         unsafe { runtime.call_with_handles(attach, &arguments, HandleCallResultKind::Handle) }?;
//!     Ok(match attached {
//!         HandleCallResult::Handle(node) => Some(node),
//!         _ => None,
//!     })
//! }
//! ```
//!
//! # What each runtime does
//!
//! On CoreCLR the call goes through a managed helper made for the exact
//! signature (the argument kinds in order, and the result kind), which calls
//! the method inside `try`/`catch`: an exception is [`Error::Managed`]. The
//! helper for a signature is generated and compiled the first time a thread
//! outside managed code calls with it. A thread in cooperative mode (a raw
//! detour, see [`gc_mode`](crate::gc_mode)) cannot generate one, so a
//! signature it is going to call with has to have been used before, or
//! prepared with [`Runtime::warm_handle_call`]; otherwise the call is an
//! error and the method is not called.
//!
//! On Mono the handles' objects are read onto the attached calling thread's
//! stack, where the collector neither moves nor frees them, and the method is
//! called directly: an exception is not caught, as with
//! [`Runtime::call_on_handle`]. Only handle and integer arguments can be
//! passed, at most six of them; a `float` or `double` argument is
//! [`Error::UnsupportedOnBackend`].
//! [`Runtime::call_with_handles_keeping_exception`] has none of those limits
//! on Mono: it goes through a generated helper there too.
//!
//! # How many arguments
//!
//! At most [`MAX_HANDLE_CALL_ARGUMENTS`] (six on Mono). The limit on CoreCLR
//! is this crate's, not the runtime's: every argument has its own slot,
//! whether the method takes it in a register or on the stack. More is
//! [`Error::TooManyArguments`], without calling.

use crate::{Error, ObjectHandle, Result, Runtime};

/// The most arguments [`Runtime::call_with_handles`] passes.
pub const MAX_HANDLE_CALL_ARGUMENTS: usize = 16;

/// One argument of a [`Runtime::call_with_handles`] call.
#[derive(Debug, Clone, Copy)]
pub enum HandleCallArgument<'a> {
    /// The object behind a GC handle (`null` for a null handle), for a
    /// parameter of any reference type.
    Handle(&'a ObjectHandle),
    /// An integer or pointer of any size up to 64 bits, as the integer call
    /// routes take them: an `int`, a `bool`, an enum, a `long`, a native
    /// pointer or a `ref`'s address.
    Integer(u64),
    /// A `float` (`System.Single`).
    Float32(f32),
    /// A `double` (`System.Double`).
    Float64(f64),
}

impl HandleCallArgument<'_> {
    /// Which kind of argument this is.
    pub fn kind(&self) -> HandleCallArgumentKind {
        match self {
            HandleCallArgument::Handle(_) => HandleCallArgumentKind::Handle,
            HandleCallArgument::Integer(_) => HandleCallArgumentKind::Integer,
            HandleCallArgument::Float32(_) => HandleCallArgumentKind::Float32,
            HandleCallArgument::Float64(_) => HandleCallArgumentKind::Float64,
        }
    }

    /// The argument as the 8 bytes a call passes: the handle's value, the
    /// integer, or the float's bits in the low bytes. CoreCLR's helpers take
    /// every argument this way.
    #[cfg(feature = "coreclr")]
    pub(crate) fn slot(&self) -> u64 {
        match *self {
            HandleCallArgument::Handle(handle) => handle.as_raw() as u64,
            HandleCallArgument::Integer(value) => value,
            HandleCallArgument::Float32(value) => u64::from(value.to_bits()),
            HandleCallArgument::Float64(value) => value.to_bits(),
        }
    }
}

/// The kind of one argument of a [`Runtime::call_with_handles`] call, without
/// its value: what [`Runtime::warm_handle_call`] is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleCallArgumentKind {
    /// An object, passed as a GC handle.
    Handle,
    /// An integer or pointer.
    Integer,
    /// A `float`.
    Float32,
    /// A `double`.
    Float64,
}

/// What the method a [`Runtime::call_with_handles`] call names returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleCallResultKind {
    /// Nothing (`void`).
    Nothing,
    /// An integer or pointer of any size up to 64 bits.
    Integer,
    /// A `float`.
    Float32,
    /// A `double`.
    Float64,
    /// A `System.String`, copied out before the thread leaves managed code.
    String,
    /// An object of any reference type, rooted in a new GC handle before the
    /// thread leaves managed code.
    Handle,
}

/// What a [`Runtime::call_with_handles`] call returned: the variant of the
/// [`HandleCallResultKind`] it was asked for.
#[derive(Debug)]
pub enum HandleCallResult {
    /// The method returns nothing.
    Nothing,
    /// The raw integer return register; a method returning less than 64 bits
    /// leaves the upper ones unspecified.
    Integer(u64),
    /// The returned `float`.
    Float32(f32),
    /// The returned `double`.
    Float64(f64),
    /// A copy of the returned string, `None` for `null`.
    String(Option<String>),
    /// A new handle to the returned object; a null handle for `null`.
    Handle(ObjectHandle),
}

/// A [`HandleCallResult`] as a backend returns it: a new handle is still its
/// raw value. Only a backend makes one, and a build without a backend
/// feature has none.
#[cfg_attr(
    not(any(feature = "coreclr", feature = "mono")),
    allow(
        dead_code,
        reason = "made by the backends, which this build has none of"
    )
)]
pub(crate) enum RawHandleCallResult {
    Nothing,
    Integer(u64),
    Float32(f32),
    Float64(f64),
    String(Option<String>),
    Handle(isize),
}

impl RawHandleCallResult {
    /// The result with its handle owned.
    ///
    /// # Safety
    /// A handle in the result is a live handle of `runtime` that nothing
    /// else frees.
    #[cfg_attr(
        not(any(feature = "coreclr", feature = "mono")),
        allow(dead_code, reason = "only a backend makes a result to convert")
    )]
    pub(crate) unsafe fn into_result(self, runtime: &Runtime) -> HandleCallResult {
        match self {
            RawHandleCallResult::Nothing => HandleCallResult::Nothing,
            RawHandleCallResult::Integer(value) => HandleCallResult::Integer(value),
            RawHandleCallResult::Float32(value) => HandleCallResult::Float32(value),
            RawHandleCallResult::Float64(value) => HandleCallResult::Float64(value),
            RawHandleCallResult::String(text) => HandleCallResult::String(text),
            RawHandleCallResult::Handle(raw) => {
                // SAFETY: by this function's contract.
                HandleCallResult::Handle(unsafe { ObjectHandle::from_raw(runtime, raw) })
            }
        }
    }
}

/// [`Error::TooManyArguments`] for more arguments than `max`.
pub(crate) fn check_argument_count(given: usize, max: usize) -> Result<()> {
    if given > max {
        return Err(Error::TooManyArguments { given, max });
    }
    Ok(())
}

impl Runtime {
    /// Calls the managed method at `method_pointer` with `arguments`, each a
    /// GC handle, an integer, a `float` or a `double` in the order the method
    /// takes them (`this` first for an instance method), and returns what the
    /// method returned as `result_kind` says to read it. See the
    /// [module docs](crate::handle_call) for what each runtime does.
    ///
    /// A handle's object is read inside managed code on CoreCLR and onto the
    /// attached thread's stack on Mono, so the collector cannot move it
    /// between the read and the call. A managed exception is
    /// [`Error::Managed`] on CoreCLR. More than
    /// [`MAX_HANDLE_CALL_ARGUMENTS`] arguments is
    /// [`Error::TooManyArguments`], without calling.
    ///
    /// ```no_run
    /// use hao_runtime::{
    ///     HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Result,
    ///     Runtime,
    /// };
    ///
    /// /// `static double Game.Geometry::Distance(Node from, Node to, float scale)`.
    /// fn distance(runtime: &Runtime, from: &ObjectHandle, to: &ObjectHandle) -> Result<f64> {
    ///     let distance = runtime.method_pointer("Game", "Game.Geometry", "Distance")? as usize;
    ///     let arguments = [
    ///         HandleCallArgument::Handle(from),
    ///         HandleCallArgument::Handle(to),
    ///         HandleCallArgument::Float32(2.0),
    ///     ];
    ///     // SAFETY: `Distance` takes two objects and a float and returns a double.
    ///     let result = unsafe {
    ///         runtime.call_with_handles(distance, &arguments, HandleCallResultKind::Float64)
    ///     }?;
    ///     match result {
    ///         HandleCallResult::Float64(value) => Ok(value),
    ///         other => unreachable!("asked for a double, got {other:?}"),
    ///     }
    /// }
    /// ```
    ///
    /// # Safety
    /// `method_pointer` is a native-callable managed method (from
    /// [`method_pointer`](Self::method_pointer) or one of the lookups) taking
    /// exactly `arguments.len()` arguments of these kinds in this order and
    /// returning what `result_kind` says. Each handle's object is of a type
    /// the parameter accepts, and each integer is valid for its parameter.
    pub unsafe fn call_with_handles(
        &self,
        method_pointer: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        check_argument_count(arguments.len(), MAX_HANDLE_CALL_ARGUMENTS)?;
        self.attach_thread();
        let result = unsafe {
            self.0
                .call_with_handles(method_pointer, arguments, result_kind)
        }?;
        // SAFETY: the backend made any handle in the result for this call.
        Ok(unsafe { result.into_result(self) })
    }

    /// Prepares [`call_with_handles`](Self::call_with_handles) for calls with
    /// arguments of `argument_kinds`, in that order, and a `result_kind`
    /// result, so that a thread in cooperative mode can make them. Call it
    /// off such a thread (at init, say). Idempotent.
    ///
    /// It prepares
    /// [`call_with_handles_keeping_exception`](Self::call_with_handles_keeping_exception)
    /// for the same calls. On Mono only that one uses what is generated, and
    /// any thread can generate it; preparing it spares the first call the
    /// time.
    ///
    /// ```no_run
    /// use hao_runtime::{HandleCallArgumentKind, HandleCallResultKind, Result, Runtime};
    ///
    /// fn prepare(runtime: &Runtime) -> Result<()> {
    ///     // For `string M(object, int, object, double)` called from a raw detour.
    ///     runtime.warm_handle_call(
    ///         &[
    ///             HandleCallArgumentKind::Handle,
    ///             HandleCallArgumentKind::Integer,
    ///             HandleCallArgumentKind::Handle,
    ///             HandleCallArgumentKind::Float64,
    ///         ],
    ///         HandleCallResultKind::String,
    ///     )
    /// }
    /// ```
    pub fn warm_handle_call(
        &self,
        argument_kinds: &[HandleCallArgumentKind],
        result_kind: HandleCallResultKind,
    ) -> Result<()> {
        check_argument_count(argument_kinds.len(), MAX_HANDLE_CALL_ARGUMENTS)?;
        self.0.warm_handle_call(argument_kinds, result_kind)
    }
}
