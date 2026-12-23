//! Handles shared by several owners and dropped anywhere.
//!
//! Dropping an [`ObjectHandle`] frees its GC handle there and then, which is
//! a call into the runtime. Some owners cannot make one: a value dropped by a
//! destructor while a lock is held that a hooked method also takes, on a
//! thread the runtime does not know, or in a raw detour before the call
//! helpers were compiled. A [`SharedObjectHandle`] is a counted reference to
//! an `ObjectHandle` whose last drop never calls the runtime. It puts the
//! handle on a list, and the listed handles are freed
//!
//! - by the main thread, when a queue was named with [`free_handles_on`]: one
//!   closure is queued for however many handles wait;
//! - by [`free_pending_handles`], called wherever calling the runtime is fine
//!   (right before some other call into it, say).
//!
//! A program that does neither keeps every object its shared handles named.
//!
//! ```no_run
//! use hao_runtime::{
//!     free_handles_on, free_pending_handles, MainThreadQueue, ObjectHandle, Result, Runtime,
//!     SharedObjectHandle,
//! };
//!
//! static QUEUE: MainThreadQueue = MainThreadQueue::new();
//!
//! fn on_start_up() {
//!     // From here on the engine's main thread frees what is dropped anywhere.
//!     free_handles_on(&QUEUE);
//! }
//!
//! fn name_length(runtime: &Runtime, get_name_length: usize, player: ObjectHandle) -> Result<u64> {
//!     let player = SharedObjectHandle::from(player);
//!     let for_the_overlay = player.clone();
//!     // The overlay's thread may be the last to let go of the player.
//!     std::thread::spawn(move || drop(for_the_overlay));
//!     // Where there is no such queue: free them next to a call that is made anyway.
//!     free_pending_handles();
//!     // SAFETY: `get_name_length` is an instance method of the player.
//!     unsafe { runtime.call_on_handle(get_name_length, &player, &[]) }
//! }
//! ```

use std::{
    mem::ManuallyDrop,
    ops::Deref,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
    },
};

use super::ObjectHandle;
use crate::MainThreadQueue;

/// The handles dropped by the last owner of a [`SharedObjectHandle`].
static PENDING: PendingHandles = PendingHandles::new();

/// A counted reference to an [`ObjectHandle`]. Clones share one GC handle,
/// and dropping the last of them, on any thread and in any state, makes no
/// call into the runtime: the handle is freed later (see the
/// [module docs](self)).
///
/// Unlike [`ObjectHandle::try_clone`], cloning this makes no second GC handle
/// and cannot fail.
#[derive(Debug, Clone)]
pub struct SharedObjectHandle(Arc<FreedLater>);

/// Hands its handle to [`PENDING`] when dropped.
#[derive(Debug)]
struct FreedLater(ManuallyDrop<ObjectHandle>);

impl From<ObjectHandle> for SharedObjectHandle {
    fn from(handle: ObjectHandle) -> Self {
        Self(Arc::new(FreedLater(ManuallyDrop::new(handle))))
    }
}

impl Deref for SharedObjectHandle {
    type Target = ObjectHandle;

    fn deref(&self) -> &ObjectHandle {
        &self.0 .0
    }
}

impl Drop for FreedLater {
    fn drop(&mut self) {
        // SAFETY: the field is not used again: this value is being dropped.
        let handle = unsafe { ManuallyDrop::take(&mut self.0) };
        PENDING.free_later(handle);
    }
}

/// Has the main thread behind `queue` free the handles that
/// [`SharedObjectHandle`]s leave behind. The first queue named is kept for
/// the rest of the process; naming another changes nothing.
///
/// While the queue refuses work (nothing pumps it yet, or it is shut down)
/// the handles wait for [`free_pending_handles`], or for a handle dropped
/// after the queue began to take work.
pub fn free_handles_on(queue: &'static MainThreadQueue) {
    let _ = PENDING.main_thread_queue.set(queue);
}

/// Frees the handles that dropped [`SharedObjectHandle`]s left behind, on the
/// calling thread, and returns how many. Costs one atomic read when there are
/// none.
///
/// A handle whose runtime the calling thread cannot call right now
/// ([`Runtime::can_call_here`](crate::Runtime::can_call_here)) keeps waiting.
/// On a CoreCLR thread in cooperative mode freeing one is a point where a
/// collection can run, so hold no object by its bare address across this.
pub fn free_pending_handles() -> usize {
    PENDING.free()
}

/// As [`free_pending_handles`], for a call that frees what waits in passing:
/// leaves the handles to the main thread when it was asked to free them.
pub(crate) fn free_pending_handles_in_passing() {
    PENDING.free_in_passing();
}

/// Handles waiting to be freed, and who was asked to free them.
struct PendingHandles {
    handles: Mutex<Vec<ObjectHandle>>,
    /// The length of `handles`, to read without the lock.
    count: AtomicUsize,
    /// Whether the main thread has a closure queued that frees the list.
    is_queued: AtomicBool,
    main_thread_queue: OnceLock<&'static MainThreadQueue>,
}

/// Goes with the closure queued for the main thread. Dropped as the closure
/// starts, or with a closure that never runs because the queue was shut
/// down: either way handles dropped from then on are not left to it.
struct Queued(&'static AtomicBool);

impl Drop for Queued {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl PendingHandles {
    const fn new() -> Self {
        Self {
            handles: Mutex::new(Vec::new()),
            count: AtomicUsize::new(0),
            is_queued: AtomicBool::new(false),
            main_thread_queue: OnceLock::new(),
        }
    }

    fn handles(&self) -> MutexGuard<'_, Vec<ObjectHandle>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lists `handle`, and asks the main thread to free the list unless it
    /// was asked already.
    fn free_later(&'static self, handle: ObjectHandle) {
        if handle.is_null() {
            return;
        }
        {
            let mut handles = self.handles();
            handles.push(handle);
            self.count.store(handles.len(), Ordering::Release);
        }
        let Some(queue) = self.main_thread_queue.get() else {
            return;
        };
        if self.is_queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let queued = Queued(&self.is_queued);
        // Refused, the closure is dropped, and `queued` with it.
        let _ = queue.queue(move || {
            // Before the list is taken: a handle listed after that needs a
            // closure of its own.
            drop(queued);
            self.free();
        });
    }

    /// Frees the list unless the main thread was asked to.
    fn free_in_passing(&self) {
        if !self.is_queued.load(Ordering::Acquire) {
            self.free();
        }
    }

    /// Frees the listed handles whose runtime the calling thread can call.
    fn free(&self) -> usize {
        if self.count.load(Ordering::Acquire) == 0 {
            return 0;
        }
        let freeable: Vec<ObjectHandle> = {
            let mut handles = self.handles();
            let (freeable, waiting) = std::mem::take(&mut *handles)
                .into_iter()
                .partition(|handle| handle.runtime.can_call_here());
            *handles = waiting;
            self.count.store(handles.len(), Ordering::Release);
            freeable
        };
        // Dropped with the lock released: freeing runs managed code, which
        // may be hooked by code that drops a shared handle.
        freeable.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_handle::table_backend::{live_handles, table_runtime};

    /// A list and a queue no other test uses.
    fn pending_and_queue() -> (&'static PendingHandles, &'static MainThreadQueue) {
        let pending = Box::leak(Box::new(PendingHandles::new()));
        let queue = Box::leak(Box::new(MainThreadQueue::new()));
        assert!(pending.main_thread_queue.set(queue).is_ok());
        (pending, queue)
    }

    fn handle(runtime: &crate::Runtime) -> ObjectHandle {
        // SAFETY: the table backend takes any address for an object's.
        unsafe { ObjectHandle::from_object_address(runtime, 0x1000) }.unwrap()
    }

    #[test]
    fn one_closure_frees_everything_dropped_before_it_ran() {
        let (runtime, backend) = table_runtime(true);
        let (pending, queue) = pending_and_queue();
        let runs = Arc::new(AtomicUsize::new(0));
        queue.mark_pump_installed();
        let counted = runs.clone();
        queue.set_waker(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        pending.free_later(handle(&runtime));
        pending.free_later(handle(&runtime));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        assert_eq!(live_handles(&backend), 2);
        queue.run_pending();
        assert_eq!(live_handles(&backend), 0);
        // The next one dropped needs a closure of its own.
        pending.free_later(handle(&runtime));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        queue.run_pending();
        assert_eq!(live_handles(&backend), 0);
    }

    #[test]
    fn a_call_leaves_the_handles_to_the_main_thread_that_was_asked() {
        let (runtime, backend) = table_runtime(true);
        let (pending, queue) = pending_and_queue();
        pending.free_later(handle(&runtime));
        pending.free_in_passing();
        assert_eq!(live_handles(&backend), 0);

        queue.mark_pump_installed();
        pending.free_later(handle(&runtime));
        pending.free_in_passing();
        assert_eq!(live_handles(&backend), 1);
        queue.run_pending();
        assert_eq!(live_handles(&backend), 0);
    }

    #[test]
    fn a_queue_that_refuses_work_leaves_the_handles_to_be_freed_by_hand() {
        let (runtime, backend) = table_runtime(true);
        let (pending, queue) = pending_and_queue();
        pending.free_later(handle(&runtime));
        assert!(!pending.is_queued.load(Ordering::Acquire));
        assert_eq!(pending.free(), 1);
        assert_eq!(live_handles(&backend), 0);

        // A handle dropped once the queue takes work goes to it.
        pending.free_later(handle(&runtime));
        queue.mark_pump_installed();
        pending.free_later(handle(&runtime));
        queue.run_pending();
        assert_eq!(live_handles(&backend), 0);
    }

    #[test]
    fn a_closure_the_shutdown_dropped_does_not_keep_the_handles() {
        let (runtime, backend) = table_runtime(true);
        let (pending, queue) = pending_and_queue();
        queue.mark_pump_installed();
        pending.free_later(handle(&runtime));
        assert!(pending.is_queued.load(Ordering::Acquire));
        // Not the main thread: the closure is dropped unrun.
        queue.shut_down();
        assert!(!pending.is_queued.load(Ordering::Acquire));
        assert_eq!(live_handles(&backend), 1);
        assert_eq!(pending.free(), 1);
        assert_eq!(live_handles(&backend), 0);
    }

    #[test]
    fn a_null_handle_is_not_listed() {
        let (runtime, _backend) = table_runtime(true);
        let (pending, _queue) = pending_and_queue();
        // SAFETY: 0 is the handle for `null`.
        pending.free_later(unsafe { ObjectHandle::from_raw(&runtime, 0) });
        assert_eq!(pending.free(), 0);
    }

    #[test]
    fn only_the_last_clone_gives_the_handle_up() {
        let (runtime, backend) = table_runtime(true);
        let first = SharedObjectHandle::from(handle(&runtime));
        let second = first.clone();
        assert_eq!(first.as_raw(), second.as_raw());
        drop(first);
        assert_eq!(second.target_address().unwrap(), 0x1000);
        drop(second);
        // Listed, not freed, by the drop itself. The other tests here use
        // lists of their own.
        assert_eq!(live_handles(&backend), 1);
        free_pending_handles();
        assert_eq!(live_handles(&backend), 0);
    }
}
