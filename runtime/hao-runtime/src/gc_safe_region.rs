//! Waiting in native code without holding up the collector:
//! [`Runtime::in_gc_safe_region`], and the thread states behind it.
//!
//! # The two states of a thread
//!
//! Both runtimes keep each thread they know in one of two states. A thread
//! running managed code is **GC-unsafe** (CoreCLR: in cooperative mode): it
//! may hold object addresses anywhere, so a collection waits for it to reach
//! a safe point, and managed code reaches one often. A thread in native code
//! is **GC-safe** (CoreCLR: in preemptive mode): the collector does not wait
//! for it, and in exchange it holds no object address the collector does not
//! know of. The runtime switches a thread's state wherever it crosses
//! between managed and native code through a transition the runtime made.
//!
//! This crate keeps to that model on a host's threads:
//!
//! - **At rest, a host thread is GC-safe.** Mono leaves the thread it starts
//!   on in that state, this crate leaves a thread it attaches to Mono
//!   ([`attach_thread`](Runtime::attach_thread), or the first call here on
//!   it) in it, and CoreCLR treats a thread outside managed code that way. A
//!   host thread may block for as long as it likes.
//! - **A call into managed code is GC-unsafe for its length.** On CoreCLR
//!   the `[UnmanagedCallersOnly]` helper a call goes through makes the
//!   switch. On Mono a method is called through its code pointer, which
//!   switches nothing, so each call route ([`invoke`](Runtime::invoke),
//!   [`call`](Runtime::call), the `try_call_*` and float routes, a
//!   [`Binding`](crate::Binding), the handle calls) switches the thread
//!   itself, from before it reads an argument object's address until the
//!   result is rooted or copied. Managed code relies on it: the first use of
//!   a class takes a lock, and Mono aborts when the thread that waits for
//!   one is not GC-unsafe.
//! - **Native code that managed code enters without a transition is still
//!   GC-unsafe.** That is a detour a hook installs
//!   ([`hook_method_raw`](Runtime::hook_method_raw)), an internal call, or a
//!   function pointer managed code calls with its own calling convention.
//!   The runtime cannot tell it from managed code, and it is the one place
//!   where a host has to say when it waits.
//!
//! On CoreCLR the crate cannot ask the runtime which state a thread is in
//! and goes by a per-thread mark, [`gc_mode`](crate::gc_mode), which such
//! native code sets with a
//! [`CooperativeScope`](crate::gc_mode::CooperativeScope). Mono is asked.
//!
//! # When a host must use it
//!
//! In native code of the third kind, around anything that waits for an
//! unbounded time: taking a lock, receiving from a channel, joining a
//! thread, waiting on a condition variable, sleeping, blocking I/O. A
//! collection started meanwhile by any thread waits for the GC-unsafe thread
//! to reach a safe point, which a thread waiting in native code never does;
//! if what it waits for needs that collection to finish (the other thread
//! allocates, say), neither ever does.
//!
//! Anywhere else the thread is GC-safe already and
//! [`in_gc_safe_region`](Runtime::in_gc_safe_region) only runs the closure,
//! so code that cannot know where it is called from may always use it.
//!
//! # What the closure may do
//!
//! Inside the region the collector does not wait for the thread, and may
//! move or free objects while the closure runs. The closure must not use a
//! managed object by its address: not read or write through one, and not
//! use after the region an address it had before it. An
//! [`ObjectHandle`] is fine, its object is found again through the handle.
//! The closure may call into the runtime: each call makes its own switch.
//!
//! [`ObjectHandle`]: crate::ObjectHandle

use std::{any::Any, ffi::c_void, panic::AssertUnwindSafe};

use crate::{Error, Result, Runtime};

/// What [`region_callback`] is given: the closure to run, and where to put a
/// panic it ends in.
struct RegionCall<'a> {
    run: &'a mut dyn FnMut(),
    panic: Option<Box<dyn Any + Send>>,
}

/// Called by the backend with the thread in a GC-safe region. A panic must
/// not unwind into the runtime's frames: it is kept for
/// [`Runtime::in_gc_safe_region`] to resume. The second argument is unused;
/// it lets a backend call this the way it calls a pinned object's callback.
unsafe extern "C" fn region_callback(context: *mut c_void, _unused: usize) {
    // SAFETY: `context` is the `RegionCall` `in_gc_safe_region` passed, which
    // outlives the call.
    let call = unsafe { &mut *(context as *mut RegionCall<'_>) };
    // CoreCLR's routes go by this mark; the thread is outside managed code
    // until this returns.
    let _mode = crate::gc_mode::PreemptiveScope::enter();
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| (call.run)()));
    call.panic = outcome.err();
}

impl Runtime {
    /// Runs `blocking_work` with the calling thread in a GC-safe region: the
    /// collector does not wait for the thread while the closure runs, so the
    /// closure may block for as long as it likes. Returns what the closure
    /// returned. See the [module docs](crate::gc_safe_region) for when a
    /// host needs this and what the closure may do.
    ///
    /// A thread that is GC-safe already (a host thread outside any call, a
    /// nested use, a thread the runtime does not know) just runs the
    /// closure. For a GC-unsafe one:
    ///
    /// - On Mono the thread enters a GC-safe region
    ///   (`mono_threads_enter_gc_safe_region`) for the closure and leaves it
    ///   after. A Mono without thread states has nothing to enter, and the
    ///   closure just runs.
    /// - On CoreCLR, where GC-unsafe means marked with a
    ///   [`CooperativeScope`](crate::gc_mode::CooperativeScope), the closure
    ///   is called the way managed code calls a native function, which takes
    ///   the thread out of managed code for its length. This needs
    ///   [`warm_try_call`](Self::warm_try_call) to have run before the
    ///   thread got there, and is an error without it. Inside the closure
    ///   [`is_cooperative`](crate::gc_mode::is_cooperative) is false, so
    ///   calls it makes take the routes of a thread outside managed code.
    ///
    /// A panic in the closure is resumed once the region is left.
    ///
    /// ```no_run
    /// use std::sync::mpsc::Receiver;
    /// use hao_runtime::{Result, Runtime};
    ///
    /// /// Waits for the next job on a thread that also calls managed code.
    /// fn next_job(runtime: &Runtime, jobs: &Receiver<u32>) -> Result<Option<u32>> {
    ///     runtime.in_gc_safe_region(|| jobs.recv().ok())
    /// }
    /// ```
    pub fn in_gc_safe_region<R>(&self, blocking_work: impl FnOnce() -> R) -> Result<R> {
        let mut blocking_work = Some(blocking_work);
        let mut returned = None;
        let mut run = || {
            if let Some(blocking_work) = blocking_work.take() {
                returned = Some(blocking_work());
            }
        };
        let mut call = RegionCall {
            run: &mut run,
            panic: None,
        };
        let context = &mut call as *mut RegionCall<'_> as *mut c_void;
        // SAFETY: `region_callback` takes this context, which lives until the
        // call below returns.
        let outcome = unsafe { self.0.in_gc_safe_region(region_callback, context) };
        if let Some(panic) = call.panic.take() {
            std::panic::resume_unwind(panic);
        }
        outcome?;
        returned.ok_or_else(|| Error::Other("the runtime did not run the closure".into()))
    }
}
