//! The two states Mono keeps a thread in, and the moves between them.
//!
//! A thread Mono knows is either **GC-unsafe**, running managed code or the
//! runtime's own, or **GC-safe**, somewhere in native code. A collection
//! waits for every GC-unsafe thread to reach a safe point and does not wait
//! for a GC-safe one. The runtime's own code relies on the state being
//! right: it blocks (on the lock a class initialiser takes, say) by moving
//! from GC-unsafe to GC-safe, and aborts the process if the thread was
//! GC-safe already.
//!
//! Mono leaves the thread that started it GC-safe, and a thread it attaches
//! GC-unsafe. A host thread that has been attached goes back to its own work
//! and may wait there for as long as it likes, so attaching one moves it to
//! GC-safe too ([`GcRegionApi::leave_thread_safe`]). That is the state of a
//! host thread at rest, and everything here follows from it:
//!
//! - A method called through its code pointer runs with no transition of
//!   its own, so [`Mono::in_managed_code`] makes the thread GC-unsafe for
//!   the length of the call, together with the reading of object addresses
//!   before it and the rooting or copying of the result after it.
//! - The runtime's own functions are entered GC-unsafe as well: a lookup, a
//!   compilation or an allocation can wait for one of the runtime's locks,
//!   which it does by moving to GC-safe itself.
//! - Native code that managed code called without a transition (a hook's
//!   detour) is GC-unsafe while it runs. [`Mono::in_gc_safe_region`] makes
//!   it GC-safe for a wait.
//!
//! Both moves are no-ops in the state they lead to, and both put back the
//! state they found, so they nest in any order.

use std::{
    ffi::c_void,
    sync::{Mutex, MutexGuard, PoisonError, TryLockError},
};

use native::Library;

use super::{Mono, Ptr};
use crate::error::Result;

/// Mono's thread-state transitions. Each takes the address of a slot on the
/// caller's stack, which bounds what the collector scans of the thread's
/// stack while it is GC-safe, and each enter function returns a cookie for
/// its exit function.
#[derive(Clone, Copy)]
pub(super) struct GcRegionApi {
    enter_safe: unsafe extern "C" fn(*mut Ptr) -> Ptr,
    exit_safe: unsafe extern "C" fn(Ptr, *mut Ptr),
    enter_unsafe: unsafe extern "C" fn(*mut Ptr) -> Ptr,
    exit_unsafe: unsafe extern "C" fn(Ptr, *mut Ptr),
}

impl GcRegionApi {
    /// The transitions, when `library` exports all four. A Mono without
    /// them keeps no such states.
    pub(super) fn resolve(library: &Library) -> Option<Self> {
        // SAFETY: the signatures are those of Mono's embedding API.
        unsafe {
            Some(Self {
                enter_safe: *library.get("mono_threads_enter_gc_safe_region").ok()?,
                exit_safe: *library.get("mono_threads_exit_gc_safe_region").ok()?,
                enter_unsafe: *library.get("mono_threads_enter_gc_unsafe_region").ok()?,
                exit_unsafe: *library.get("mono_threads_exit_gc_unsafe_region").ok()?,
            })
        }
    }

    /// Makes the calling thread GC-safe for good, if it is not already: the
    /// next stretch of managed code makes it GC-unsafe for its own length.
    ///
    /// # Safety
    /// The thread is attached, and no managed frame is on its stack.
    #[inline(never)]
    pub(super) unsafe fn leave_thread_safe(&self) {
        let mut stack_mark: Ptr = std::ptr::null_mut();
        // Entering a GC-safe region from one aborts; a null cookie from the
        // move the other way says the thread was GC-unsafe already.
        let was_safe = unsafe { (self.enter_unsafe)(&mut stack_mark) };
        if was_safe.is_null() {
            // The cookie is dropped: nothing leaves this region.
            unsafe { (self.enter_safe)(&mut stack_mark) };
        } else {
            unsafe { (self.exit_unsafe)(was_safe, &mut stack_mark) };
        }
    }
}

/// Puts back the state a transition found when dropped, so that a panic
/// unwinding through the region leaves it too.
struct Restore {
    exit: unsafe extern "C" fn(Ptr, *mut Ptr),
    cookie: Ptr,
    stack_mark: *mut Ptr,
}

impl Drop for Restore {
    fn drop(&mut self) {
        // SAFETY: the cookie is the one the matching enter function gave
        // this thread, and the stack slot is alive in the frame that made
        // this value.
        unsafe { (self.exit)(self.cookie, self.stack_mark) };
    }
}

impl Mono {
    /// Runs `managed_work` with the calling thread GC-unsafe, as managed
    /// code runs: attached, and waited for by the collector, which scans its
    /// whole stack. Everything that calls a method through its code pointer
    /// or holds an object's bare address goes through here.
    #[inline(never)]
    pub(crate) fn in_managed_code<R>(&self, managed_work: impl FnOnce() -> R) -> R {
        self.attach_thread();
        let Some(api) = &self.gc_regions else {
            return managed_work();
        };
        let mut stack_mark: Ptr = std::ptr::null_mut();
        // A null cookie when the thread was GC-unsafe already; leaving with
        // it changes nothing.
        let cookie = unsafe { (api.enter_unsafe)(&mut stack_mark) };
        let _restore = Restore {
            exit: api.exit_unsafe,
            cookie,
            stack_mark: &mut stack_mark,
        };
        managed_work()
    }

    /// Calls `callback(context, 0)` with the calling thread GC-safe, so the
    /// collector does not wait for it. A thread Mono does not know is not
    /// waited for, and neither is one that is GC-safe already: both just
    /// run the callback, as does a Mono without thread states.
    ///
    /// # Safety
    /// `callback` is sound to call with `context`.
    #[inline(never)]
    pub(super) unsafe fn in_gc_safe_region(
        &self,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        let attached = !unsafe { (self.api.domain_get)() }.is_null();
        let Some(api) = self.gc_regions.as_ref().filter(|_| attached) else {
            unsafe { callback(context, 0) };
            return Ok(());
        };
        let mut stack_mark: Ptr = std::ptr::null_mut();
        // Entering a GC-safe region from one aborts, and Mono has no query
        // for the state. Entering a GC-unsafe region is allowed from either
        // and tells them apart: a null cookie means nothing changed.
        let was_safe = unsafe { (api.enter_unsafe)(&mut stack_mark) };
        if !was_safe.is_null() {
            unsafe { (api.exit_unsafe)(was_safe, &mut stack_mark) };
            unsafe { callback(context, 0) };
            return Ok(());
        }
        let cookie = unsafe { (api.enter_safe)(&mut stack_mark) };
        let _restore = Restore {
            exit: api.exit_safe,
            cookie,
            stack_mark: &mut stack_mark,
        };
        unsafe { callback(context, 0) };
        Ok(())
    }

    /// Locks `mutex`, waiting for it with the calling thread GC-safe: for a
    /// lock whose holder may itself be waiting for a collection.
    pub(super) fn lock_waiting_gc_safe<'a, T>(&self, mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
        /// The mutex to lock, and the guard once it is.
        type Wait<'a, T> = (&'a Mutex<T>, Option<MutexGuard<'a, T>>);

        unsafe extern "C" fn wait<T>(context: *mut c_void, _: usize) {
            // SAFETY: the `Wait` below, which outlives the call and which
            // nothing else uses during it.
            let (mutex, guard) = unsafe { &mut *context.cast::<Wait<'_, T>>() };
            *guard = Some(mutex.lock().unwrap_or_else(PoisonError::into_inner));
        }

        match mutex.try_lock() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {}
        }
        let mut waited: Wait<'a, T> = (mutex, None);
        let context = (&raw mut waited).cast::<c_void>();
        // SAFETY: `wait` takes exactly this context.
        match unsafe { self.in_gc_safe_region(wait::<T>, context) } {
            Ok(()) => waited.1.expect("the wait ended with the lock held"),
            Err(_) => mutex.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}
