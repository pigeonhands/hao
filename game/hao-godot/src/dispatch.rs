//! Work for Godot's main thread.
//!
//! Godot's managed API may only be called from its main thread. Code that
//! runs on another thread (an egui overlay, a background task) can use
//! [`queue`] to fire-and-forget a closure, or [`call`] to run a closure
//! and wait for its result.
//!
//! This is one [`MainThreadQueue`] for the process, pumped once per frame by
//! the [`lifecycle`](crate::lifecycle) pump; see [`hao_runtime::dispatch`]
//! for what it guarantees. In short:
//!
//! - [`call`] made on the main thread itself (from a per-frame callback, a
//!   queued closure, or a hook the game runs there) runs its closure inline;
//! - work is refused until a lifecycle pump is installed, and a [`call`] until
//!   the pump has run a frame (which is how the main thread is known);
//! - after [`lifecycle::shutdown`](crate::lifecycle::shutdown) nothing is
//!   accepted, and no [`call`] is left waiting;
//! - a panic in a queued closure is caught and logged, and the rest still
//!   run; a [`call`] whose closure panicked returns an error.
//!
//! Code that holds the main thread while it waits on something else (an egui
//! bridge's wait loop) keeps queued work moving with [`drain_pending`], and
//! [`set_waker`] tells it when there is some.
//!
//! ```no_run
//! use hao_godot::{dispatch, engine};
//!
//! std::thread::spawn(|| {
//!     // Runs on Godot's main thread at its next frame; this thread waits.
//!     let frames = dispatch::call(|| {
//!         let runtime = hao_godot::runtime()?;
//!         engine::engine::get_process_frames(runtime)
//!     });
//!     match frames {
//!         Ok(Ok(frames)) => println!("{frames} frames so far"),
//!         Ok(Err(error)) => println!("the call failed: {error}"),
//!         Err(error) => println!("not run: {error}"),
//!     }
//! });
//! ```

use hao_runtime::{MainThreadQueue, Result};

static QUEUE: MainThreadQueue = MainThreadQueue::new();

/// The process's queue itself, for what this module has no function for:
/// [`free_handles_on`](hao_runtime::free_handles_on), or a report of a queue
/// nothing runs.
///
/// The [`lifecycle`](crate::lifecycle) pumps it and shuts it down; leave both
/// to it.
///
/// ```
/// use std::time::Duration;
///
/// let queue = hao_godot::dispatch::main_thread_queue();
/// // Objects dropped on any thread are freed at the next frame.
/// hao_runtime::free_handles_on(queue);
/// queue.on_stall(Duration::from_secs(5), |stall| eprintln!("the queue: {stall:?}"));
/// ```
pub fn main_thread_queue() -> &'static MainThreadQueue {
    &QUEUE
}

/// Installs a function that is called, on the thread handing work over, each
/// time a closure is queued. Use it to wake a main thread that is waiting on
/// something else, so it can call [`drain_pending`] without polling.
pub fn set_waker(waker: impl Fn() + Send + Sync + 'static) {
    QUEUE.set_waker(waker);
}

/// Runs what is queued on the calling thread, which should be the main
/// thread: the closures expect to run there.
pub fn drain_pending() {
    QUEUE.run_pending();
}

/// Queues `job` to run on Godot's main thread at its next frame, and returns
/// without waiting for it.
///
/// # Errors
/// [`Error::Dispatch`](hao_runtime::Error::Dispatch) while no lifecycle pump
/// is installed, and once the lifecycle is shut down.
pub fn queue(job: impl FnOnce() + Send + 'static) -> Result<()> {
    Ok(QUEUE.queue(job)?)
}

/// Runs `job` on Godot's main thread and waits for its result. On the main
/// thread itself, runs `job` right away.
///
/// # Errors
/// [`Error::Dispatch`](hao_runtime::Error::Dispatch) with the reason: no pump
/// is installed, the pump hasn't run a frame yet (so the main thread isn't
/// known), the lifecycle is shut down (also for a call that was waiting when
/// it was), or `job` panicked.
pub fn call<R: Send + 'static>(job: impl FnOnce() -> R + Send + 'static) -> Result<R> {
    Ok(QUEUE.call(job)?)
}
