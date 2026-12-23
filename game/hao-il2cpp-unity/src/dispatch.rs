//! Main-thread dispatch queue.
//!
//! Unity's API may only be called from its main thread. Code that runs on
//! another thread (an egui overlay, a background task) can use [`queue`] to
//! fire-and-forget a closure, or [`call`] to run a closure and block until
//! the result is ready.
//!
//! The queue is drained once per frame via [`super::on_update`], and can
//! also be drained explicitly with [`drain_pending`] from any code that
//! holds the main thread (e.g. the egui bridge's wait loop).
//!
//! This is one [`MainThreadQueue`] for the process; see
//! [`hao_runtime::dispatch`] for what it guarantees. In short:
//!
//! - [`call`] made on the main thread itself (from an
//!   [`on_init`](crate::on_init) callback, a queued job, or a hook the game
//!   runs there) runs its closure inline: queuing it would wait for a drain
//!   that can't start until the caller returns. A caller can therefore batch
//!   many main-thread operations into one round trip by `call`ing a closure
//!   that makes them, even when each operation goes through `call` on its own.
//! - The main thread is the one that started the runtime, known to every
//!   thread as soon as the runtime has started; in a game the mod was
//!   injected into after that, it is known once a frame has been pumped, and
//!   a [`call`] from another thread is refused until then.
//! - After [`shutdown`](crate::shutdown) nothing is accepted, and no [`call`]
//!   is left waiting.
//! - A panic in a queued job is caught and logged and the remaining jobs
//!   still run; a [`call`] whose closure panicked returns an error. As with
//!   [`on_update`](crate::on_update) callbacks, a managed exception escaping
//!   a job aborts the process.
//!
//! Work that wasn't run is an [`Error::Dispatch`] with the reason.
//!
//! A waker ([`set_waker`]) lets the dispatch module notify sleeping main-
//! thread code (like a condvar wait) that work has been queued, so it can
//! wake up and call [`drain_pending`] without polling.
//!
//! ```no_run
//! use hao_il2cpp_unity::{dispatch, screen};
//!
//! std::thread::spawn(|| {
//!     // Runs on Unity's main thread on the next frame; this thread waits.
//!     // (The runtime's `Error` isn't `Send`, so convert it inside the closure.)
//!     if let Ok(size) = dispatch::call(|| screen::size().ok()) {
//!         println!("screen is {size:?}");
//!     }
//!     // Fire and forget.
//!     let _ = dispatch::queue(|| {
//!         let _ = hao_il2cpp_unity::log("hello from a background thread");
//!     });
//! });
//! ```

use std::sync::OnceLock;

use hao_il2cpp_runtime::{Error, Result};
use hao_runtime::{DispatchError, MainThreadQueue};

static QUEUE: MainThreadQueue = MainThreadQueue::new();
static PUMP_ERR: OnceLock<Option<String>> = OnceLock::new();

/// The process's queue itself, for what this module has no function for, such
/// as a report of a queue nothing runs.
///
/// Hand work over with [`queue`] and [`call`], which install the per-frame
/// pump first: until one of them has, the queue refuses everything. The
/// [`lifecycle`](crate::shutdown) shuts it down.
///
/// ```
/// use std::time::Duration;
///
/// hao_il2cpp_unity::dispatch::main_thread_queue()
///     .on_stall(Duration::from_secs(5), |stall| eprintln!("the queue: {stall:?}"));
/// ```
pub fn main_thread_queue() -> &'static MainThreadQueue {
    &QUEUE
}

/// Stops the queue: what is queued is dropped (or run, on the main thread),
/// which ends every waiting [`call`].
pub(crate) fn shut_down() {
    QUEUE.shut_down();
}

/// Records the thread that started the runtime, when it is known, as Unity's
/// main thread. Any thread can do this.
pub(crate) fn adopt_init_thread() {
    if let Some(init_thread) = hao_il2cpp_runtime::init_thread() {
        QUEUE.set_main_thread_id(init_thread);
    }
}

/// Whether the calling thread is Unity's main thread: the one that started
/// the runtime or, when that wasn't seen, the one the per-frame pump runs on
/// (known once a frame has been pumped; `false` before then).
pub fn is_main_thread() -> bool {
    adopt_init_thread();
    QUEUE.is_main_thread()
}

fn dispatch_error(error: DispatchError) -> Error {
    Error::Dispatch(error.to_string())
}

/// The per-frame pump: runs on Unity's main thread, which it records.
fn pump() {
    QUEUE.pump();
}

fn ensure_pump() -> Result<()> {
    if QUEUE.is_shut_down() {
        return Err(dispatch_error(DispatchError::ShutDown));
    }
    let err = PUMP_ERR.get_or_init(|| match super::lifecycle::on_update(pump) {
        Ok(()) => {
            QUEUE.mark_pump_installed();
            None
        }
        Err(e) => Some(e.to_string()),
    });
    match err {
        None => Ok(()),
        Some(msg) => Err(Error::Dispatch(format!(
            "the per-frame pump could not be installed: {msg}"
        ))),
    }
}

/// Installs a waker that is called (from the queuing thread) every time a
/// new job is pushed. Use this to wake a condvar or similar so the main
/// thread can call [`drain_pending`] promptly instead of polling.
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    QUEUE.set_waker(f);
}

/// Runs all pending jobs on the current thread, then returns. Safe to call
/// from any thread, but only useful on the main thread — the jobs expect
/// to run there.
pub fn drain_pending() {
    QUEUE.run_pending();
}

/// Queues `f` to run on Unity's main thread on the next frame. Returns
/// immediately without waiting for `f` to execute.
///
/// # Errors
/// [`Error::Dispatch`] when the per-frame pump can't be installed, and after
/// [`shutdown`](crate::shutdown).
pub fn queue(f: impl FnOnce() + Send + 'static) -> Result<()> {
    ensure_pump()?;
    QUEUE.queue(f).map_err(dispatch_error)
}

/// Runs `f` on Unity's main thread and blocks the caller until the result
/// is ready. On the main thread itself, runs `f` right away.
///
/// # Errors
/// [`Error::Dispatch`] with the reason: the per-frame pump can't be
/// installed, the main thread isn't known yet, the lifecycle is shut down
/// (also for a call that was waiting when it was), or `f` panicked.
pub fn call<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R> {
    if !is_main_thread() {
        ensure_pump()?;
    }
    QUEUE.call(f).map_err(dispatch_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn a_panicking_job_does_not_stop_the_drain() {
        let ran_after_panic = Arc::new(AtomicBool::new(false));
        let flag = ran_after_panic.clone();
        QUEUE.mark_pump_installed();
        QUEUE.queue(|| panic!("job panics")).unwrap();
        QUEUE
            .queue(move || flag.store(true, Ordering::SeqCst))
            .unwrap();
        drain_pending();
        assert!(ran_after_panic.load(Ordering::SeqCst));
    }

    #[test]
    fn work_that_cannot_run_is_a_dispatch_error() {
        // No runtime is loaded here, so no pump can be installed.
        assert!(matches!(queue(|| {}), Err(Error::Dispatch(_))));
        let called = std::thread::spawn(|| call(|| 1)).join().unwrap();
        assert!(matches!(called, Err(Error::Dispatch(_))), "{called:?}");
    }
}
