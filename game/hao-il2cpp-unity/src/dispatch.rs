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
//! [`call`] made on the main thread itself (from a queued job, or a hook the
//! game runs there) runs its closure inline: queuing it would wait for a drain
//! that can't start until the caller returns. A caller can therefore batch many
//! main-thread operations into one round trip by `call`ing a closure that makes
//! them, even when each operation goes through `call` on its own.
//!
//! A panic in a queued job is caught and logged and the remaining jobs still
//! run; a [`call`] whose closure panicked returns an error. As with
//! [`on_update`](crate::on_update) callbacks, a managed exception escaping a
//! job aborts the process.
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

use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;

use hao_il2cpp_runtime::{Error, Result};

type Job = Box<dyn FnOnce() + Send>;
type Waker = Box<dyn Fn() + Send + Sync>;

static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
static PUMP_ERR: OnceLock<Option<String>> = OnceLock::new();
static WAKER: Mutex<Option<Waker>> = Mutex::new(None);
/// Unity's main thread, recorded by the first per-frame pump.
static MAIN_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// Whether the calling thread is Unity's main thread. Known once the per-frame
/// pump has run (it is installed by the first [`queue`] or [`call`]); `false`
/// before then.
pub fn is_main_thread() -> bool {
    MAIN_THREAD.get() == Some(&std::thread::current().id())
}

/// The per-frame pump: runs on Unity's main thread, which it records.
fn pump() {
    MAIN_THREAD.get_or_init(|| std::thread::current().id());
    drain();
}

fn ensure_pump() -> Result<()> {
    let err = PUMP_ERR.get_or_init(|| match super::lifecycle::on_update(pump) {
        Ok(()) => None,
        Err(e) => Some(e.to_string()),
    });
    match err {
        None => Ok(()),
        Some(msg) => Err(Error::Exception(msg.clone())),
    }
}

fn drain() {
    let jobs: Vec<Job> = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
    for job in jobs {
        super::lifecycle::run_guarded("dispatch job", job);
    }
}

fn wake() {
    if let Some(w) = &*WAKER.lock().unwrap_or_else(|e| e.into_inner()) {
        w();
    }
}

/// Installs a waker that is called (from the queuing thread) every time a
/// new job is pushed. Use this to wake a condvar or similar so the main
/// thread can call [`drain_pending`] promptly instead of polling.
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    *WAKER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
}

/// Runs all pending jobs on the current thread, then returns. Safe to call
/// from any thread, but only useful on the main thread — the jobs expect
/// to run there.
pub fn drain_pending() {
    drain();
}

/// Queues `f` to run on Unity's main thread on the next frame. Returns
/// immediately without waiting for `f` to execute.
pub fn queue(f: impl FnOnce() + Send + 'static) -> Result<()> {
    ensure_pump()?;
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Box::new(f));
    wake();
    Ok(())
}

/// Runs `f` on Unity's main thread and blocks the caller until the result
/// is ready. On the main thread itself, runs `f` right away.
pub fn call<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R> {
    if is_main_thread() {
        return Ok(f());
    }
    ensure_pump()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    tracing::trace!("dispatch::call: queuing job");
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Box::new(move || {
            tracing::trace!("dispatch: running job on main thread");
            let _ = tx.send(f());
        }));
    wake();
    let result = rx
        .recv()
        .map_err(|_| Error::Exception("main-thread dispatch: job panicked or was dropped".into()));
    tracing::trace!("dispatch::call: job completed");
    result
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
        {
            let mut queue = QUEUE.lock().unwrap();
            queue.push(Box::new(|| panic!("job panics")));
            queue.push(Box::new(move || flag.store(true, Ordering::SeqCst)));
        }
        drain_pending();
        assert!(ran_after_panic.load(Ordering::SeqCst));
    }
}
