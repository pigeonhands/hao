//! Which GC mode the calling thread is in, as far as hao-runtime can tell.
//!
//! CoreCLR runs managed code only in *cooperative* mode: the GC has to wait for
//! such a thread to reach a safepoint before it can move objects. Native code
//! normally runs in *preemptive* mode, where the GC ignores the thread. Rust
//! code is reached from managed code in one of two ways:
//!
//! - through a P/Invoke: an unmanaged `calli`, a [`hook_method`] callback
//!   (which the hook's managed detour calls that way), or the imported function
//!   a [`patch_call`] rewrite calls. The runtime switches the thread to
//!   preemptive mode first, and leaves a record on the stack that lets the GC
//!   find the managed callers further up;
//! - by patching JIT-compiled code to jump straight to native code (a
//!   [`hook_method_raw`] detour): no transition happens. The thread is still in
//!   cooperative mode, and the GC can't see past the native frame, so whatever
//!   can start a collection there leaves the callers with stale references.
//!   Such an entry point marks itself with [`CooperativeScope::enter`].
//!
//! Neither way of calling managed code back works in both modes. Calling a
//! JIT-compiled entry point directly from a preemptive thread runs managed code
//! the GC doesn't wait for (it can move objects under it), while entering an
//! `[UnmanagedCallersOnly]` helper from a cooperative thread is a fatal error.
//! [`Binding`](crate::Binding)'s `call*` methods (and [`Runtime::invoke`]) pick
//! from this module's flag: a direct call when [`is_cooperative`], otherwise the
//! loader's `[UnmanagedCallersOnly]` invoke helpers, which make the transition.
//! Everything that needs the loader's lookup helpers ([`Binding::resolve`] the
//! first time, [`Runtime::method_pointer`], …) fails with an error instead of
//! aborting when called while the flag is set; resolve bindings beforehand with
//! [`Runtime::resolve_all`].
//!
//! The flag is per thread and defaults to "not cooperative", which is right for
//! threads that never entered managed code, for P/Invoke callbacks (a
//! [`patch_call`] import included) and for [`hook_method`] callbacks (which
//! clear it while they run). Only a detour that managed code jumps to directly,
//! installed with [`hook_method_raw`] or by other means, marks itself with
//! [`CooperativeScope::enter`]. A P/Invoke callback that can run underneath
//! such a detour (the detour calls managed code, which calls the import) says
//! so with [`PreemptiveScope::enter`], so that its calls don't inherit the
//! detour's mark.
//!
//! ```
//! use hao_runtime::gc_mode::{is_cooperative, CooperativeScope, PreemptiveScope};
//!
//! // A function managed code reaches through a P/Invoke, e.g. the import of a
//! // `patch_call` rewrite.
//! extern "C" fn imported_by_managed_code() {
//!     let _mode = PreemptiveScope::enter();
//!     assert!(!is_cooperative());
//!     // Binding calls made here go through the `[UnmanagedCallersOnly]` helpers.
//! }
//!
//! // SAFETY: (for the example only) stands in for a raw detour's mark.
//! let _detour = unsafe { CooperativeScope::enter() };
//! imported_by_managed_code();
//! assert!(is_cooperative());
//! ```
//!
//! [`patch_call`]: crate::rewrite::patch_call
//! [`hook_method`]: crate::Runtime::hook_method
//! [`hook_method_raw`]: crate::Runtime::hook_method_raw
//! [`Runtime::invoke`]: crate::Runtime::invoke
//! [`Binding::resolve`]: crate::Binding::resolve
//! [`Runtime::method_pointer`]: crate::Runtime::method_pointer
//! [`Runtime::resolve_all`]: crate::Runtime::resolve_all

use std::{cell::Cell, marker::PhantomData};

thread_local! {
    static COOPERATIVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether the calling thread is inside a [`CooperativeScope`]: called from
/// managed code without a GC transition, so it is in cooperative mode.
pub fn is_cooperative() -> bool {
    COOPERATIVE.with(Cell::get)
}

/// Marks the calling thread as running in cooperative GC mode until dropped,
/// restoring the previous state then (scopes nest).
///
/// Not `Send`: the mark belongs to the thread that made it.
#[must_use = "the thread is only marked while the scope is alive"]
pub struct CooperativeScope {
    previous: bool,
    _thread_bound: PhantomData<*const ()>,
}

impl CooperativeScope {
    /// Marks the calling thread as cooperative.
    ///
    /// # Safety
    /// The thread must really be in cooperative mode for the scope's lifetime:
    /// reached from managed code without a GC transition, as an inline hook on
    /// JIT-compiled code is. Marking a preemptive thread makes binding calls run
    /// managed code that the GC does not wait for.
    pub unsafe fn enter() -> Self {
        let previous = COOPERATIVE.with(|flag| flag.replace(true));
        Self {
            previous,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for CooperativeScope {
    fn drop(&mut self) {
        COOPERATIVE.with(|flag| flag.set(self.previous));
    }
}

/// Marks the calling thread as outside managed code (in preemptive GC mode)
/// until dropped, restoring the previous state then. For native code that
/// managed code reaches through a P/Invoke, which may run underneath a
/// [`CooperativeScope`] further up the same thread's stack.
///
/// Not `Send`: the mark belongs to the thread that made it.
#[must_use = "the thread is only marked while the scope is alive"]
pub struct PreemptiveScope {
    previous: bool,
    _thread_bound: PhantomData<*const ()>,
}

impl PreemptiveScope {
    /// Marks the calling thread as preemptive.
    ///
    /// Wrongly marking a thread that is in cooperative mode is not undefined
    /// behaviour, but it is fatal: the next binding call tries to enter an
    /// `[UnmanagedCallersOnly]` helper, and the runtime ends the process.
    pub fn enter() -> Self {
        Self {
            previous: COOPERATIVE.with(|flag| flag.replace(false)),
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for PreemptiveScope {
    fn drop(&mut self) {
        COOPERATIVE.with(|flag| flag.set(self.previous));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_nest_and_restore() {
        assert!(!is_cooperative());
        {
            let _outer = unsafe { CooperativeScope::enter() };
            assert!(is_cooperative());
            {
                let _inner = unsafe { CooperativeScope::enter() };
                assert!(is_cooperative());
            }
            assert!(is_cooperative(), "leaving the inner scope keeps the outer");
        }
        assert!(!is_cooperative());
    }

    #[test]
    fn a_transition_inside_a_cooperative_scope_is_preemptive() {
        let _detour = unsafe { CooperativeScope::enter() };
        {
            let _callback = PreemptiveScope::enter();
            assert!(!is_cooperative());
        }
        assert!(is_cooperative());
    }

    #[test]
    fn the_flag_is_per_thread() {
        let _scope = unsafe { CooperativeScope::enter() };
        assert!(!std::thread::spawn(is_cooperative).join().unwrap());
        assert!(is_cooperative());
    }
}
