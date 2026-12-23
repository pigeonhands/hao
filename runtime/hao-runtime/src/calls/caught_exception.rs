//! A managed exception caught by a call, kept as an object, and thrown again
//! where managed code can catch it.
//!
//! [`Runtime::call_with_handles`] reports what the method threw as
//! [`Error::Managed`](crate::Error::Managed): a type name and a message.
//! [`Runtime::call_with_handles_keeping_exception`] makes the same call and
//! keeps the exception itself too, rooted in an [`ObjectHandle`]
//! ([`CaughtException`]). The handle is an object like any other: pass it to
//! managed code, read its fields, or hand it to the rethrow entry.
//!
//! ```no_run
//! use hao_runtime::{
//!     HandleCallArgument, HandleCallOutcome, HandleCallResult, HandleCallResultKind, Result,
//!     Runtime,
//! };
//!
//! /// `static long Game.Save::Write(long slot, double progress)`.
//! fn write(runtime: &Runtime, slot: u64) -> Result<Option<u64>> {
//!     let write = runtime.method_pointer("Game", "Game.Save", "Write")? as usize;
//!     let arguments = [
//!         HandleCallArgument::Integer(slot),
//!         HandleCallArgument::Float64(0.5),
//!     ];
//!     // SAFETY: `Write` takes a long and a double and returns a long.
//!     let outcome = unsafe {
//!         runtime.call_with_handles_keeping_exception(
//!             write,
//!             &arguments,
//!             HandleCallResultKind::Integer,
//!         )
//!     }?;
//!     match outcome {
//!         HandleCallOutcome::Returned(HandleCallResult::Integer(written)) => Ok(Some(written)),
//!         HandleCallOutcome::Returned(other) => unreachable!("asked for an integer: {other:?}"),
//!         HandleCallOutcome::Threw(caught) => {
//!             // `caught.exception` is the thrown object, alive until dropped.
//!             println!("{}: {}", caught.type_name, caught.message);
//!             Ok(None)
//!         }
//!     }
//! }
//! ```
//!
//! # Throwing it again from a detour
//!
//! A detour patched over a compiled managed method (see
//! [`hook_method_raw`](crate::Runtime::hook_method_raw)) runs on native
//! frames the runtime's exception handling cannot unwind, so nothing may be
//! thrown through it. A detour that calls the method's original code and
//! wants the method's caller to see what that code threw does it in two
//! steps:
//!
//! 1. It calls the original with
//!    [`call_with_handles_keeping_exception`](Runtime::call_with_handles_keeping_exception):
//!    the exception is caught inside managed code, below the detour's
//!    frames, and comes back as a [`CaughtException`]. The original has run
//!    once and is not run again.
//! 2. It takes the handle's value
//!    ([`CaughtException::into_rethrow_argument`]), returns through its
//!    native frames until the stack and the callee-saved registers are what
//!    they were when the hooked method was entered (the return address of the
//!    method's caller on top of the stack), puts the value in the first
//!    argument register and **jumps** to [`Runtime::rethrow_entry`].
//!
//! The entry is the compiled code of an ordinary managed method,
//! `static void Rethrow(nint exception)`. Entered that way it runs as if the
//! hooked method's caller had called it: no native frame is left on the
//! stack. It reads the exception out of the handle, frees the handle, and
//! throws the exception with the stack trace it already has, so a `catch`
//! in the caller receives the object the original threw, and its
//! `StackTrace` still names where. The entry does not return.
//!
//! The same holds on Mono, whose compiled methods are entered the same way.
//!
//! What makes the jump work is that the entry is ordinary compiled code. The
//! pointers either runtime gives native code to call are not: an
//! `[UnmanagedCallersOnly]` method entered from managed code ends the process
//! on CoreCLR, and a thunk made by Mono hands the exception to its own
//! caller, so the hooked method's caller never sees it.
//!
//! ```no_run
//! use hao_runtime::{
//!     gc_mode::CooperativeScope, HandleCallArgument, HandleCallOutcome, HandleCallResult,
//!     HandleCallResultKind, Runtime,
//! };
//!
//! /// What the detour's assembly does next.
//! #[repr(C)]
//! pub struct Verdict {
//!     /// 0 to return `result` to the hooked method's caller; otherwise the
//!     /// address to jump to with `argument` in the first argument register.
//!     pub jump_to: usize,
//!     pub argument: isize,
//!     pub result: u64,
//! }
//!
//! /// Called by the detour's assembly for a hooked `static long M(long)`,
//! /// with the argument and the address of the method's original code.
//! /// `runtime.warm_try_call()` and `runtime.warm_handle_call(..)` for this
//! /// shape ran when the hook was installed.
//! unsafe extern "C" fn on_call(runtime: &Runtime, original: usize, value: u64) -> Verdict {
//!     // SAFETY: managed code jumped to the detour with no transition.
//!     let _mode = unsafe { CooperativeScope::enter() };
//!     let give_up = Verdict { jump_to: 0, argument: 0, result: 0 };
//!     let arguments = [HandleCallArgument::Integer(value)];
//!     // SAFETY: `original` is `M`'s code, which takes a long and returns one.
//!     let outcome = unsafe {
//!         runtime.call_with_handles_keeping_exception(
//!             original,
//!             &arguments,
//!             HandleCallResultKind::Integer,
//!         )
//!     };
//!     match outcome {
//!         Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(result))) => {
//!             Verdict { jump_to: 0, argument: 0, result }
//!         }
//!         Ok(HandleCallOutcome::Threw(caught)) => match runtime.rethrow_entry() {
//!             // The entry frees the handle.
//!             Ok(entry) => Verdict {
//!                 jump_to: entry,
//!                 argument: caught.into_rethrow_argument(),
//!                 result: 0,
//!             },
//!             Err(_) => give_up,
//!         },
//!         _ => give_up,
//!     }
//! }
//! ```
//!
//! A hook made with a library that restores that state itself, and lets the
//! hook choose the address it resumes at, has no register to put the handle
//! in. It resumes at the address [`CaughtException::rethrow_on_resume`]
//! gives, after [`Runtime::prepare_rethrow`] at install time (x86-64).
//!
//! # Limits
//!
//! - A call passes at most [`MAX_HANDLE_CALL_ARGUMENTS`] arguments
//!   ([`Error::TooManyArguments`](crate::Error::TooManyArguments) beyond
//!   that), and neither passes nor returns a struct by value. On Mono
//!   [`Runtime::invoke_method_keeping_exception`] does both.
//! - The jump has to be made with the hooked method's entry state restored.
//!   A `call` to the entry from native code, or a jump with native frames
//!   still on the stack, ends the process when the exception reaches them.
//! - The handle's value is consumed by the entry. Jump there once per
//!   handle, and do not free the handle as well.
//! - On CoreCLR the thread is in cooperative mode at the jump, as it is on
//!   entry to a detour. A thread in preemptive mode (a
//!   [`hook_method`](crate::Runtime::hook_method) callback) must not jump
//!   there; such a callback's exceptions are carried by the hook's own stub.
//! - [`Runtime::rethrow_entry`] compiles the method the first time. A thread
//!   in cooperative mode cannot, so [`Runtime::warm_try_call`] (CoreCLR) has
//!   to have run before the detour does.
//! - The caught object's stack trace grows by the frames it was thrown again
//!   through, after a line that marks the end of the original's.

#[cfg(target_arch = "x86_64")]
mod rethrow_on_resume;

use crate::handle_call::{
    check_argument_count, HandleCallArgument, HandleCallResult, HandleCallResultKind,
    RawHandleCallResult, MAX_HANDLE_CALL_ARGUMENTS,
};
use crate::invoke::{InvokeArg, MethodHandle};
use crate::{ObjectHandle, Result, Runtime};

/// A managed exception a call threw, caught before it left managed code.
#[derive(Debug)]
pub struct CaughtException {
    /// The thrown object, alive for as long as the handle is.
    pub exception: ObjectHandle,
    /// The exception type's full name, e.g. `System.InvalidOperationException`.
    /// Empty where it couldn't be read.
    pub type_name: String,
    /// The exception's `Message`. Empty where it couldn't be read.
    pub message: String,
}

impl CaughtException {
    /// Gives the handle up as the argument of [`Runtime::rethrow_entry`],
    /// which frees it. See the [module docs](crate::caught_exception).
    pub fn into_rethrow_argument(self) -> isize {
        self.exception.into_raw()
    }

    /// The exception as [`Error::Managed`](crate::Error::Managed), which
    /// keeps no object.
    pub fn into_error(self) -> crate::Error {
        crate::Error::Managed {
            type_name: self.type_name,
            message: self.message,
        }
    }
}

impl std::fmt::Display for CaughtException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "managed exception {}: {}", self.type_name, self.message)
    }
}

/// How a [`Runtime::call_with_handles_keeping_exception`] call ended.
#[derive(Debug)]
pub enum HandleCallOutcome {
    /// The method returned: the variant of the
    /// [`HandleCallResultKind`] asked for.
    Returned(HandleCallResult),
    /// The method threw.
    Threw(CaughtException),
}

/// How a [`Runtime::invoke_method_keeping_exception`] call ended.
#[derive(Debug)]
pub enum InvokeMethodOutcome {
    /// The method returned: the result's address, as
    /// [`Runtime::invoke_method`] gives it.
    Returned(usize),
    /// The method threw.
    Threw(CaughtException),
}

/// A [`CaughtException`] as a backend returns it: the handle is still its
/// raw value.
#[cfg_attr(
    not(any(feature = "coreclr", feature = "mono")),
    allow(
        dead_code,
        reason = "made by the backends, which this build has none of"
    )
)]
pub(crate) struct RawCaughtException {
    pub(crate) exception: isize,
    pub(crate) type_name: String,
    pub(crate) message: String,
}

/// A [`HandleCallOutcome`] as a backend returns it.
#[cfg_attr(
    not(any(feature = "coreclr", feature = "mono")),
    allow(
        dead_code,
        reason = "made by the backends, which this build has none of"
    )
)]
pub(crate) enum RawHandleCallOutcome {
    Returned(RawHandleCallResult),
    Threw(RawCaughtException),
}

impl Runtime {
    /// As [`call_with_handles`](Self::call_with_handles), with an exception
    /// the method throws kept as an object: the call returns
    /// [`HandleCallOutcome::Threw`] with a new handle to the thrown
    /// exception, its type name and its message, in place of
    /// [`Error::Managed`](crate::Error::Managed). See the
    /// [module docs](crate::caught_exception).
    ///
    /// On CoreCLR the call goes through the same generated helper as
    /// [`call_with_handles`](Self::call_with_handles), so
    /// [`warm_handle_call`](Self::warm_handle_call) prepares both for a
    /// thread in cooperative mode. On Mono it goes through such a helper too,
    /// so floats and up to [`MAX_HANDLE_CALL_ARGUMENTS`] arguments can be
    /// passed, which the direct call there cannot. An exception no handle could be made for
    /// (the runtime is out of memory) is still
    /// [`Error::Managed`](crate::Error::Managed).
    ///
    /// # Safety
    /// As for [`call_with_handles`](Self::call_with_handles).
    pub unsafe fn call_with_handles_keeping_exception(
        &self,
        method_pointer: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallOutcome> {
        check_argument_count(arguments.len(), MAX_HANDLE_CALL_ARGUMENTS)?;
        self.attach_thread();
        let outcome = unsafe {
            self.0
                .call_with_handles_keeping_exception(method_pointer, arguments, result_kind)
        }?;
        Ok(match outcome {
            RawHandleCallOutcome::Returned(result) => {
                // SAFETY: the backend made any handle in it for this call.
                HandleCallOutcome::Returned(unsafe { result.into_result(self) })
            }
            RawHandleCallOutcome::Threw(caught) => HandleCallOutcome::Threw(CaughtException {
                // SAFETY: the backend made the handle for this call alone.
                exception: unsafe { ObjectHandle::from_raw(self, caught.exception) },
                type_name: caught.type_name,
                message: caught.message,
            }),
        })
    }

    /// As [`invoke_method`](Self::invoke_method), with an exception the
    /// method throws kept as an object: the call returns
    /// [`InvokeMethodOutcome::Threw`] with a new handle to the thrown
    /// exception in place of [`Error::Managed`](crate::Error::Managed).
    ///
    /// This is the catching call for a method that takes a struct by value
    /// ([`InvokeArg::Value`]), which
    /// [`call_with_handles_keeping_exception`](Self::call_with_handles_keeping_exception)
    /// does not pass. Mono only: on CoreCLR it returns
    /// [`Error::UnsupportedOnBackend`](crate::Error::UnsupportedOnBackend).
    ///
    /// ```no_run
    /// use hao_runtime::{caught_exception::InvokeMethodOutcome, InvokeArg, Result, Runtime};
    ///
    /// /// `static void Game.Hud::Move(UnityEngine.Rect area, int layer)`.
    /// fn move_hud(runtime: &Runtime, area: [f32; 4]) -> Result<bool> {
    ///     let move_hud = runtime.method_handle("Game", "Game.Hud", "Move", 2, &[])?;
    ///     let area: Vec<u8> = area.iter().flat_map(|side| side.to_ne_bytes()).collect();
    ///     let arguments = [InvokeArg::Value(&area), InvokeArg::I32(3)];
    ///     // SAFETY: `Move` is static and takes a `Rect` (four floats) and an int.
    ///     let outcome =
    ///         unsafe { runtime.invoke_method_keeping_exception(move_hud, 0, &arguments) }?;
    ///     Ok(match outcome {
    ///         InvokeMethodOutcome::Returned(_) => true,
    ///         InvokeMethodOutcome::Threw(caught) => {
    ///             println!("{caught}");
    ///             false
    ///         }
    ///     })
    /// }
    /// ```
    ///
    /// # Safety
    /// As for [`invoke_method`](Self::invoke_method).
    pub unsafe fn invoke_method_keeping_exception(
        &self,
        method: MethodHandle,
        this: usize,
        args: &[InvokeArg<'_>],
    ) -> Result<InvokeMethodOutcome> {
        self.attach_thread();
        let outcome = self
            .0
            .invoke_method_keeping_exception(method.as_raw(), this, args)?;
        Ok(match outcome {
            Ok(result) => InvokeMethodOutcome::Returned(result),
            Err(caught) => InvokeMethodOutcome::Threw(CaughtException {
                // SAFETY: the backend made the handle for this call alone.
                exception: unsafe { ObjectHandle::from_raw(self, caught.exception) },
                type_name: caught.type_name,
                message: caught.message,
            }),
        })
    }

    /// The address of the compiled managed method that throws a kept
    /// exception again: `static void Rethrow(nint exception)`, taking the
    /// value of a GC handle to the exception
    /// ([`CaughtException::into_rethrow_argument`]). It frees the handle and
    /// throws the exception with the stack trace it has; it does not return.
    ///
    /// The entry is for a detour to jump to in place of resuming the method
    /// it is patched over, with that method's entry state restored: see the
    /// [module docs](crate::caught_exception) for what that takes and what
    /// goes wrong otherwise.
    ///
    /// The method is compiled the first time this is called, which a CoreCLR
    /// thread in cooperative mode cannot do:
    /// [`warm_try_call`](Self::warm_try_call) compiles it beforehand.
    ///
    /// ```no_run
    /// use hao_runtime::{Result, Runtime};
    ///
    /// /// At start-up, off any detour: what the detour will jump to.
    /// fn prepare(runtime: &Runtime) -> Result<usize> {
    ///     runtime.warm_try_call()?;
    ///     runtime.rethrow_entry()
    /// }
    /// ```
    pub fn rethrow_entry(&self) -> Result<usize> {
        self.0.rethrow_entry()
    }
}
