//! The Rust side of a hook with a typed closure: what it is called with, and
//! [`Original`].

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    marker::PhantomData,
};

use super::managed_detour::{passed::Passed, CallOutcome, HookedCall, RunningCall};
use crate::{
    call::{CallArgs, ClrAbi},
    CaughtException,
};

/// A hook callback running on this thread.
struct Active {
    id: u64,
    /// What the original threw when it was called last.
    thrown: Option<CaughtException>,
}

thread_local! {
    /// The callbacks running on this thread, innermost last.
    static ACTIVE: RefCell<Vec<Active>> = const { RefCell::new(Vec::new()) };
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// Marks a callback as running on this thread until dropped.
struct ActiveCallback(u64);

impl ActiveCallback {
    fn enter() -> Self {
        let id = NEXT_ID.get();
        NEXT_ID.set(id + 1);
        ACTIVE.with_borrow_mut(|active| active.push(Active { id, thrown: None }));
        Self(id)
    }

    fn is_running(id: u64) -> bool {
        ACTIVE.with_borrow(|active| active.iter().any(|callback| callback.id == id))
    }

    /// Replaces what the original threw last, and gives what it was. That is
    /// dropped or thrown by the caller, outside the borrow: either can enter
    /// managed code.
    fn swap_thrown(id: u64, thrown: Option<CaughtException>) -> Option<CaughtException> {
        ACTIVE.with_borrow_mut(|active| {
            let callback = active.iter_mut().find(|callback| callback.id == id)?;
            std::mem::replace(&mut callback.thrown, thrown)
        })
    }
}

impl Drop for ActiveCallback {
    fn drop(&mut self) {
        let ended = ACTIVE.with_borrow_mut(Vec::pop);
        drop(ended);
    }
}

/// Calls the original, un-hooked code of a method from inside a
/// [`hook_method`](crate::Runtime::hook_method) callback. Its `call` takes the
/// same argument tuple as the callback (the instance first for instance
/// methods).
///
/// It belongs to the call it was passed to: it can't be sent to another thread,
/// and using one after its callback returned panics.
pub struct Original<Args, R> {
    call: RunningCall,
    callback_id: u64,
    _signature: PhantomData<fn(Args) -> R>,
}

impl<Args: CallArgs, R: ClrAbi> Original<Args, R> {
    /// Calls the original code with `args`.
    ///
    /// If it throws, this returns a zero value (a null object), and the
    /// exception goes on to the managed caller once the callback returns, in
    /// place of the callback's result. Calling the original again drops the
    /// exception of the call before.
    ///
    /// An object it returns stays alive, and in place, until the callback
    /// returns or calls the original again.
    ///
    /// # Panics
    /// When called after the callback it was passed to has returned.
    pub fn call(&self, args: Args) -> R {
        assert!(
            ActiveCallback::is_running(self.callback_id),
            "a hook's Original was used after its callback returned"
        );
        // SAFETY: the callback is running, so its detour's frame is live.
        let call = unsafe { self.call.get() };
        let slots = args.slots();
        let arguments: Vec<*mut c_void> = slots
            .iter()
            .zip(call.arguments())
            .map(|(slot, passed)| match passed {
                // The closure has the address of a struct.
                Passed::Struct(_) => *slot as *mut c_void,
                Passed::Nothing
                | Passed::Boolean
                | Passed::Primitive(_)
                | Passed::Object
                | Passed::ByRef
                | Passed::Pointer => std::ptr::from_ref(slot).cast_mut().cast(),
            })
            .collect();
        // SAFETY: the hook checked `Args` against the method's signature.
        let thrown = unsafe { call.call_original_with(arguments.as_ptr()) }.err();
        let failed = thrown.is_some();
        drop(ActiveCallback::swap_thrown(self.callback_id, thrown));
        let result = if failed { 0 } else { call.result_slot() };
        // SAFETY: the hook checked `R` against what the method returns, and
        // zero is a value of every `ClrAbi` type.
        unsafe { read_slot(result) }
    }
}

/// The `R` in the low bytes of `slot`.
///
/// # Safety
/// Those bytes must be a valid `R`.
unsafe fn read_slot<R: ClrAbi>(slot: u64) -> R {
    const { assert!(size_of::<R>() <= 8, "a ClrAbi type is at most 8 bytes") };
    unsafe { (&raw const slot).cast::<R>().read_unaligned() }
}

/// A Rust closure usable as a hook for a method with arguments `Args` returning
/// `R`. Implemented for `Fn(args..., Original<(args...,), R>) -> R`, for 0 to 6
/// arguments.
///
/// The callback runs outside managed code, in preemptive GC mode (see
/// [`crate::gc_mode`]), like a P/Invoke: collections don't wait for it, and it
/// can make binding calls and resolve bindings. Object and `ref` arguments are
/// pinned while it runs. An object it gets elsewhere has to be kept alive by
/// other means, also to be returned.
///
/// A callback that panics is caught at the hook (unwinding into the managed
/// caller is undefined); the panic is logged and the original method runs with
/// the same arguments, so its result is returned instead — even if the callback
/// had already called the original before panicking.
pub trait HookCallback<Args, R>: Send + Sync + 'static {
    /// Calls the closure with an argument from the low bytes of each slot.
    ///
    /// # Safety
    /// `slots` has a valid value for each of `Args`.
    #[doc(hidden)]
    unsafe fn call_with(&self, slots: &[u64], original: Original<Args, R>) -> R;
}

/// Runs `callback` for one call of a hooked method.
///
/// # Safety
/// `Args` and `R` were checked against the method's signature.
pub(super) unsafe fn run<Args: CallArgs, R: ClrAbi>(
    callback: &impl HookCallback<Args, R>,
    call: &mut HookedCall<'_>,
) -> CallOutcome {
    let slots: Vec<u64> = (0..call.arguments().len())
        .map(|index| call.argument_slot(index))
        .collect();
    let active = ActiveCallback::enter();
    let original = Original {
        call: call.running(),
        callback_id: active.0,
        _signature: PhantomData,
    };
    // SAFETY: the slots hold the method's arguments, which `Args` stand for.
    let result = unsafe { callback.call_with(&slots, original) };
    if let Some(thrown) = ActiveCallback::swap_thrown(active.0, None) {
        return CallOutcome::Throw(thrown);
    }
    let mut slot = 0u64;
    const { assert!(size_of::<R>() <= 8, "a ClrAbi type is at most 8 bytes") };
    // SAFETY: the value fits the slot.
    unsafe { (&raw mut slot).cast::<R>().write_unaligned(result) };
    call.set_result_slot(slot);
    CallOutcome::ReturnOriginal
}

macro_rules! callback {
    ($($t:ident)*) => {
        impl<F, $($t: ClrAbi,)* R: ClrAbi> HookCallback<($($t,)*), R> for F
        where
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            #[allow(unused_mut, unused_variables)]
            unsafe fn call_with(&self, slots: &[u64], original: Original<($($t,)*), R>) -> R {
                let mut slots = slots.iter();
                self(
                    // SAFETY: the caller's contract.
                    $(unsafe { read_slot::<$t>(*slots.next().expect("a slot for each argument")) },)*
                    original,
                )
            }
        }
    };
}

callback!();
callback!(A);
callback!(A B);
callback!(A B C);
callback!(A B C D);
callback!(A B C D E);
callback!(A B C D E G);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_nest_per_thread() {
        let outer = ActiveCallback::enter();
        let id = outer.0;
        {
            let inner = ActiveCallback::enter();
            assert!(ActiveCallback::is_running(inner.0));
            assert!(ActiveCallback::is_running(id));
        }
        assert!(ActiveCallback::is_running(id));
        assert!(!std::thread::spawn(move || ActiveCallback::is_running(id))
            .join()
            .unwrap());
        drop(outer);
        assert!(!ActiveCallback::is_running(id));
    }
}
