//! Which GC mode the calling thread is in, as far as hao-runtime can tell.
//!
//! CoreCLR runs managed code only in *cooperative* mode: the GC has to wait for
//! such a thread to reach a safepoint before it can move objects. Native code
//! normally runs in *preemptive* mode, where the GC ignores the thread. Rust
//! code is reached from managed code in one of two ways:
//!
//! - through a P/Invoke (e.g. an IL-rewritten method calling an exported
//!   function, or an unmanaged `calli`): the runtime switches the thread to
//!   preemptive mode first;
//! - through an inline hook on JIT-compiled code (a [`hook_method`] callback, a
//!   native pump detour): no transition happens, so the thread is still in
//!   cooperative mode.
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
//! hao-runtime's own hook trampolines set the flag around their callbacks. A
//! hand-written detour installed with [`hook_method_raw`] (or any other inline
//! hook on managed code) marks itself with [`CooperativeScope::enter`].
//!
//! The flag is per thread and defaults to "not cooperative", which is right for
//! threads that never entered managed code and for P/Invoke callbacks.
//!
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
    fn the_flag_is_per_thread() {
        let _scope = unsafe { CooperativeScope::enter() };
        assert!(!std::thread::spawn(is_cooperative).join().unwrap());
        assert!(is_cooperative());
    }
}
