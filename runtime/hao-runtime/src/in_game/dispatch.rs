//! A queue of work for an engine's main thread.
//!
//! A game engine's managed API may usually be called only from its main
//! thread. Code on another thread (an overlay, a background task) hands a
//! closure to a [`MainThreadQueue`]: [`queue`](MainThreadQueue::queue) to fire
//! and forget, [`call`](MainThreadQueue::call) to wait for its result. The
//! main thread runs what is queued once per frame, from whatever per-frame
//! callback the engine offers, by calling [`pump`](MainThreadQueue::pump).
//!
//! The queue knows nothing about a managed runtime: it needs no backend
//! feature, and its errors are its own ([`DispatchError`]).
//!
//! ```
//! use hao_runtime::dispatch::MainThreadQueue;
//!
//! static QUEUE: MainThreadQueue = MainThreadQueue::new();
//!
//! // At start-up, on the engine's main thread: say which thread that is and
//! // that something will pump the queue every frame.
//! QUEUE.set_main_thread();
//! QUEUE.mark_pump_installed();
//!
//! // On any other thread: run a closure on the main thread and wait for it.
//! let worker = std::thread::spawn(|| QUEUE.call(|| 6 * 7));
//!
//! // Every frame, on the main thread (here: until the worker has its answer).
//! while !worker.is_finished() {
//!     QUEUE.pump();
//!     std::thread::yield_now();
//! }
//! assert_eq!(worker.join().unwrap(), Ok(42));
//!
//! // When the game exits: nothing is accepted any more, nobody is left waiting.
//! QUEUE.shut_down();
//! assert!(QUEUE.queue(|| ()).is_err());
//! ```
//!
//! # What can't block forever
//!
//! - A [`call`](MainThreadQueue::call) on the main thread runs its closure
//!   right there: queued, it would wait for a pump that can't start until the
//!   caller returns.
//! - A `call` before the main thread is known is refused
//!   ([`DispatchError::MainThreadUnknown`]): it could be the main thread
//!   asking, and would then wait for itself. Record the main thread with
//!   [`set_main_thread`](MainThreadQueue::set_main_thread) at start-up, or
//!   from another thread with
//!   [`set_main_thread_id`](MainThreadQueue::set_main_thread_id); the first
//!   [`pump`](MainThreadQueue::pump) records it otherwise.
//! - Work handed over before anything pumps the queue is refused
//!   ([`DispatchError::PumpNotInstalled`]).
//! - After [`shut_down`](MainThreadQueue::shut_down) nothing is accepted
//!   ([`DispatchError::ShutDown`]), and a `call` that was waiting returns that
//!   error if its closure was dropped.
//!
//! A queue that takes work which nothing then runs (the pump sits in a method
//! this game never calls) holds a `queue`d closure and a waiting `call`
//! alike: [`on_stall`](MainThreadQueue::on_stall) reports it.
//!
//! A panic in a queued closure is caught and logged and the rest still run; a
//! `call` whose closure panicked returns [`DispatchError::JobPanicked`].

mod stall;

pub use stall::Stall;
use stall::StallWatch;

use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{mpsc, Arc, Mutex, OnceLock},
    thread::ThreadId,
};

type Job = Box<dyn FnOnce() + Send>;
type Waker = Box<dyn Fn() + Send + Sync>;

/// Why a [`MainThreadQueue`] didn't run a closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DispatchError {
    /// Nothing pumps the queue yet: the closure would never run. See
    /// [`MainThreadQueue::mark_pump_installed`].
    #[error("nothing runs the main-thread queue yet")]
    PumpNotInstalled,
    /// [`call`](MainThreadQueue::call) was made before the main thread was
    /// known, when it can't be told whether the caller is that thread and
    /// would wait for itself. See [`MainThreadQueue::set_main_thread`] and
    /// [`MainThreadQueue::set_main_thread_id`].
    #[error("the main thread isn't known yet, so a call can't safely wait for it")]
    MainThreadUnknown,
    /// The queue was shut down: the closure was refused, or dropped unrun.
    #[error("the main-thread queue is shut down")]
    ShutDown,
    /// The closure panicked on the main thread.
    #[error("the closure panicked on the main thread")]
    JobPanicked,
}

/// What a queue holds, under one lock so a closure is never accepted after
/// the shutdown that would have dropped it.
struct State {
    jobs: Vec<Job>,
    pump_installed: bool,
    shut_down: bool,
    /// Whether a closure has been run.
    has_run: bool,
    stall_watch: Option<Arc<StallWatch>>,
}

/// Work for an engine's main thread, handed over from any thread and run by
/// the main thread once per frame. See the [module docs](self).
///
/// Meant for a `static`: an engine has one main thread, and the crate that
/// knows how to get a per-frame callback from it owns the queue for it.
pub struct MainThreadQueue {
    state: Mutex<State>,
    main_thread: OnceLock<ThreadId>,
    waker: Mutex<Option<Waker>>,
}

impl Default for MainThreadQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl MainThreadQueue {
    /// An empty queue that accepts nothing yet: see
    /// [`mark_pump_installed`](Self::mark_pump_installed).
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                jobs: Vec::new(),
                pump_installed: false,
                shut_down: false,
                has_run: false,
                stall_watch: None,
            }),
            main_thread: OnceLock::new(),
            waker: Mutex::new(None),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the calling thread as the main thread, if none is recorded
    /// yet. Call it from code the engine runs on its main thread at start-up,
    /// so a [`call`](Self::call) made there before the first frame runs inline
    /// instead of being refused.
    pub fn set_main_thread(&self) {
        self.set_main_thread_id(std::thread::current().id());
    }

    /// Records `thread` as the main thread, if none is recorded yet. For code
    /// that learns which thread is the engine's main thread while running on
    /// another one: from then on a [`call`](Self::call) on `thread` runs
    /// inline, and one from any other thread is queued for it once a pump is
    /// known to be there ([`mark_pump_installed`](Self::mark_pump_installed),
    /// or a first [`pump`](Self::pump)).
    ///
    /// ```
    /// use hao_runtime::dispatch::MainThreadQueue;
    ///
    /// static QUEUE: MainThreadQueue = MainThreadQueue::new();
    ///
    /// // The engine's main thread, as some other thread came to know it.
    /// let main_thread = std::thread::current().id();
    /// std::thread::spawn(move || QUEUE.set_main_thread_id(main_thread))
    ///     .join()
    ///     .unwrap();
    ///
    /// assert!(QUEUE.is_main_thread());
    /// assert_eq!(QUEUE.call(|| 6 * 7), Ok(42));
    /// ```
    pub fn set_main_thread_id(&self, thread: ThreadId) {
        self.main_thread.get_or_init(|| thread);
    }

    /// Whether the calling thread is the recorded main thread; `false` while
    /// none is recorded.
    pub fn is_main_thread(&self) -> bool {
        self.main_thread.get() == Some(&std::thread::current().id())
    }

    /// Says that something now calls [`pump`](Self::pump) every frame, so
    /// closures can be accepted: they will run. Call it once the per-frame
    /// callback is registered with the engine. A first `pump` says the same.
    pub fn mark_pump_installed(&self) {
        self.state().pump_installed = true;
    }

    /// Whether closures are accepted: something pumps the queue and it isn't
    /// shut down.
    pub fn is_accepting(&self) -> bool {
        let state = self.state();
        state.pump_installed && !state.shut_down
    }

    /// Whether [`shut_down`](Self::shut_down) was called.
    pub fn is_shut_down(&self) -> bool {
        self.state().shut_down
    }

    /// Installs a function that is called, on the thread handing work over,
    /// each time a closure is queued. Use it to wake a main thread that is
    /// waiting on something else, so it can call
    /// [`run_pending`](Self::run_pending) without polling.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(waker));
    }

    /// The per-frame call, made by the main thread: records the caller as the
    /// main thread if none is recorded, counts as
    /// [`mark_pump_installed`](Self::mark_pump_installed), and runs what is
    /// queued. Does nothing once the queue is shut down.
    pub fn pump(&self) {
        self.set_main_thread();
        self.mark_pump_installed();
        self.run_pending();
    }

    /// Runs what is queued on the calling thread, which should be the main
    /// thread: the closures expect to run there. For main-thread code that
    /// waits on something and wants queued work to keep moving meanwhile.
    /// Closures queued while these run wait for the next call.
    pub fn run_pending(&self) {
        let (jobs, stall_watch) = {
            let mut state = self.state();
            let jobs = std::mem::take(&mut state.jobs);
            if jobs.is_empty() {
                return;
            }
            state.has_run = true;
            (jobs, state.stall_watch.take())
        };
        if let Some(stall_watch) = stall_watch {
            stall_watch.is_over(true);
        }
        for job in jobs {
            // A `call`'s closure reports its own panic; this is for `queue`'s.
            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                tracing::error!("a closure queued for the main thread panicked");
            }
        }
    }

    /// Accepts `job`, or says why not.
    fn push(&self, job: Job) -> Result<(), DispatchError> {
        let stall_watch = {
            let mut state = self.state();
            if state.shut_down {
                return Err(DispatchError::ShutDown);
            }
            if !state.pump_installed {
                return Err(DispatchError::PumpNotInstalled);
            }
            state.jobs.push(job);
            state.stall_watch.clone()
        };
        if let Some(stall_watch) = stall_watch {
            stall_watch.took_one();
        }
        if let Some(waker) = &*self.waker.lock().unwrap_or_else(|e| e.into_inner()) {
            waker();
        }
        Ok(())
    }

    /// Queues `job` to run on the main thread at its next pump, and returns
    /// without waiting for it.
    ///
    /// # Errors
    /// [`DispatchError::PumpNotInstalled`] while nothing pumps the queue,
    /// [`DispatchError::ShutDown`] once it is shut down.
    pub fn queue(&self, job: impl FnOnce() + Send + 'static) -> Result<(), DispatchError> {
        self.push(Box::new(job))
    }

    /// Runs `job` on the main thread and waits for its result. On the main
    /// thread itself, runs it right away.
    ///
    /// # Errors
    /// - [`DispatchError::ShutDown`] once the queue is shut down, on any
    ///   thread, and for a call that was waiting when its closure was dropped
    ///   by the shutdown.
    /// - [`DispatchError::MainThreadUnknown`] while no main thread is
    ///   recorded.
    /// - [`DispatchError::PumpNotInstalled`] while nothing pumps the queue
    ///   (off the main thread).
    /// - [`DispatchError::JobPanicked`] when `job` panicked on the main thread.
    ///   On the main thread itself the panic isn't caught: it is the caller's.
    pub fn call<R: Send + 'static>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, DispatchError> {
        if self.is_shut_down() {
            return Err(DispatchError::ShutDown);
        }
        if self.main_thread.get().is_none() {
            return Err(DispatchError::MainThreadUnknown);
        }
        if self.is_main_thread() {
            return Ok(job());
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        self.push(Box::new(move || {
            let _ = sender.send(catch_unwind(AssertUnwindSafe(job)));
        }))?;
        match receiver.recv() {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_panic)) => Err(DispatchError::JobPanicked),
            // The closure was dropped without running, which only a shutdown
            // does.
            Err(mpsc::RecvError) => Err(DispatchError::ShutDown),
        }
    }

    /// Stops the queue for good: nothing is accepted from here on. What is
    /// still queued is run if the caller is the main thread (its last chance
    /// to run where it was promised to), and dropped unrun otherwise; either
    /// way no [`call`](Self::call) is left waiting. Calling it again does
    /// nothing.
    pub fn shut_down(&self) {
        let (jobs, stall_watch) = {
            let mut state = self.state();
            state.shut_down = true;
            (std::mem::take(&mut state.jobs), state.stall_watch.take())
        };
        if let Some(stall_watch) = stall_watch {
            stall_watch.is_over(false);
        }
        if !self.is_main_thread() {
            // Dropping a `call`'s closure drops its sender, which ends the wait.
            return;
        }
        for job in jobs {
            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                tracing::error!("a closure queued for the main thread panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicBool, AtomicU32, Ordering},
        time::Duration,
    };

    use super::*;

    /// A queue whose main thread is the test's, pumped by the test.
    fn pumped_queue() -> Arc<MainThreadQueue> {
        let queue = Arc::new(MainThreadQueue::new());
        queue.set_main_thread();
        queue.mark_pump_installed();
        queue
    }

    /// Runs `on_worker` on another thread and pumps `queue` here until it
    /// returns; fails rather than hang if it never does.
    fn pump_until_done<T: Send + 'static>(
        queue: &Arc<MainThreadQueue>,
        on_worker: impl FnOnce(&MainThreadQueue) -> T + Send + 'static,
    ) -> T {
        let (sender, receiver) = mpsc::channel();
        let worker_queue = queue.clone();
        std::thread::spawn(move || {
            let _ = sender.send(on_worker(&worker_queue));
        });
        for _ in 0..5_000 {
            queue.pump();
            if let Ok(result) = receiver.recv_timeout(Duration::from_millis(1)) {
                return result;
            }
        }
        panic!("the worker is still waiting for the main thread");
    }

    #[test]
    fn a_call_runs_on_the_main_thread_and_returns_its_result() {
        let queue = pumped_queue();
        let main_thread = std::thread::current().id();
        let ran_on = pump_until_done(&queue, |queue| queue.call(|| std::thread::current().id()));
        assert_eq!(ran_on, Ok(main_thread));
    }

    #[test]
    fn a_call_on_the_main_thread_runs_inline_before_any_pump() {
        let queue = MainThreadQueue::new();
        queue.set_main_thread();
        // No pump is installed: queued, this would never run.
        assert_eq!(queue.call(|| 7), Ok(7));
    }

    #[test]
    fn a_main_thread_recorded_by_id_from_another_thread_takes_calls_before_a_pump() {
        let queue = Arc::new(MainThreadQueue::new());
        let main_thread = std::thread::current().id();
        let recording_queue = queue.clone();
        std::thread::spawn(move || recording_queue.set_main_thread_id(main_thread))
            .join()
            .unwrap();
        assert!(queue.is_main_thread());
        // No pump has run: on the main thread the call runs inline.
        assert_eq!(queue.call(|| 7), Ok(7));
        // From another thread it is queued for the recorded thread.
        queue.mark_pump_installed();
        let ran_on = pump_until_done(&queue, |queue| queue.call(|| std::thread::current().id()));
        assert_eq!(ran_on, Ok(main_thread));
    }

    #[test]
    fn the_first_recorded_main_thread_stays() {
        let queue = MainThreadQueue::new();
        queue.set_main_thread();
        let other_thread = std::thread::spawn(|| std::thread::current().id())
            .join()
            .unwrap();
        queue.set_main_thread_id(other_thread);
        assert!(queue.is_main_thread());
    }

    #[test]
    fn a_call_is_refused_while_the_main_thread_is_unknown() {
        let queue = MainThreadQueue::new();
        queue.mark_pump_installed();
        assert_eq!(queue.call(|| 7), Err(DispatchError::MainThreadUnknown));
        // The first pump records it.
        queue.pump();
        assert_eq!(queue.call(|| 7), Ok(7));
    }

    #[test]
    fn work_is_refused_while_nothing_pumps_the_queue() {
        let queue = Arc::new(MainThreadQueue::new());
        queue.set_main_thread();
        assert_eq!(queue.queue(|| ()), Err(DispatchError::PumpNotInstalled));
        let off_main = queue.clone();
        let called = std::thread::spawn(move || off_main.call(|| 7))
            .join()
            .unwrap();
        assert_eq!(called, Err(DispatchError::PumpNotInstalled));
        assert!(!queue.is_accepting());
    }

    #[test]
    fn queued_closures_run_at_the_next_pump_in_order() {
        let queue = pumped_queue();
        let order = Arc::new(Mutex::new(Vec::new()));
        for index in 0..3 {
            let order = order.clone();
            queue
                .queue(move || order.lock().unwrap().push(index))
                .unwrap();
        }
        assert!(order.lock().unwrap().is_empty());
        queue.pump();
        assert_eq!(*order.lock().unwrap(), [0, 1, 2]);
    }

    #[test]
    fn a_panicking_closure_does_not_stop_the_rest() {
        let queue = pumped_queue();
        let ran_after_panic = Arc::new(AtomicBool::new(false));
        let flag = ran_after_panic.clone();
        queue.queue(|| panic!("the closure panics")).unwrap();
        queue
            .queue(move || flag.store(true, Ordering::SeqCst))
            .unwrap();
        queue.pump();
        assert!(ran_after_panic.load(Ordering::SeqCst));
    }

    #[test]
    fn a_call_whose_closure_panics_says_so() {
        let queue = pumped_queue();
        let called = pump_until_done(&queue, |queue| {
            queue.call(|| -> u32 { panic!("the closure panics") })
        });
        assert_eq!(called, Err(DispatchError::JobPanicked));
    }

    #[test]
    fn a_waiting_call_returns_when_the_queue_is_shut_down_from_another_thread() {
        let queue = pumped_queue();
        let ran = Arc::new(AtomicBool::new(false));
        let (flag, waiting_queue) = (ran.clone(), queue.clone());
        // Never pumped: the call waits until the shutdown.
        let waiting = std::thread::spawn(move || {
            waiting_queue.call(move || flag.store(true, Ordering::SeqCst))
        });
        let (sender, receiver) = mpsc::channel();
        let stopping_queue = queue.clone();
        std::thread::spawn(move || {
            // Once the call is queued.
            while stopping_queue.state().jobs.is_empty() {
                std::thread::yield_now();
            }
            stopping_queue.shut_down();
            let _ = sender.send(waiting.join().unwrap());
        });
        let called = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the call is still waiting after the shutdown");
        assert_eq!(called, Err(DispatchError::ShutDown));
        assert!(
            !ran.load(Ordering::SeqCst),
            "dropped, not run off the main thread"
        );
    }

    #[test]
    fn a_shutdown_on_the_main_thread_runs_what_is_queued() {
        let queue = pumped_queue();
        let ran = Arc::new(AtomicU32::new(0));
        for _ in 0..2 {
            let ran = ran.clone();
            queue
                .queue(move || {
                    ran.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap();
        }
        queue.shut_down();
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn nothing_is_accepted_after_a_shutdown() {
        let queue = pumped_queue();
        queue.shut_down();
        assert!(queue.is_shut_down() && !queue.is_accepting());
        assert_eq!(queue.queue(|| ()), Err(DispatchError::ShutDown));
        // On the main thread too.
        assert_eq!(queue.call(|| 7), Err(DispatchError::ShutDown));
        let off_main = queue.clone();
        let called = std::thread::spawn(move || off_main.call(|| 7))
            .join()
            .unwrap();
        assert_eq!(called, Err(DispatchError::ShutDown));
    }

    #[test]
    fn the_waker_is_told_about_each_queued_closure() {
        let queue = pumped_queue();
        let woken = Arc::new(AtomicU32::new(0));
        let count = woken.clone();
        queue.set_waker(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        queue.queue(|| ()).unwrap();
        queue.queue(|| ()).unwrap();
        assert_eq!(woken.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_closure_can_hand_over_more_work_and_call_inline() {
        let queue = pumped_queue();
        let inner_queue = queue.clone();
        let result = Arc::new(Mutex::new(None));
        let stored = result.clone();
        queue
            .queue(move || {
                // Runs on the main thread, so this runs inline.
                *stored.lock().unwrap() = Some(inner_queue.call(|| 5));
                inner_queue.queue(|| ()).unwrap();
            })
            .unwrap();
        queue.pump();
        assert_eq!(*result.lock().unwrap(), Some(Ok(5)));
        assert_eq!(queue.state().jobs.len(), 1, "queued for the next pump");
    }
}
