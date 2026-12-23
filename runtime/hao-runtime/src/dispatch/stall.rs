//! Telling when nothing runs a queue.
//!
//! A queue takes closures as soon as something is set up to pump it.
//! Whether the game ever gets there is another matter: the method the pump
//! was put in may be one this game never calls, and then every closure is
//! held for good and nothing says so. [`MainThreadQueue::on_stall`] does.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use super::MainThreadQueue;

/// What [`MainThreadQueue::on_stall`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stall {
    /// A closure has been queued for `waited` and the queue has never run
    /// one. What is queued stays queued until something pumps the queue.
    NothingRuns {
        /// How long the first closure has waited.
        waited: Duration,
    },
    /// The queue runs after all: it just started on its first closure, after
    /// [`NothingRuns`](Self::NothingRuns) was reported.
    RunsAfterAll {
        /// How long the first closure waited.
        waited: Duration,
    },
}

/// Watches one queue until it has run a closure.
pub(super) struct StallWatch {
    after: Duration,
    report: Box<dyn Fn(Stall) + Send + Sync>,
    progress: Mutex<Progress>,
}

/// How far the watched queue has got.
#[derive(Clone, Copy)]
enum Progress {
    NothingQueued,
    /// The first closure was queued then, and none has run.
    Waiting(Instant),
    /// As `Waiting`, and that was reported.
    Reported(Instant),
    Ran,
}

impl StallWatch {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The queue took a closure. After the first one, a thread waits to see
    /// whether it runs.
    pub(super) fn took_one(self: &Arc<Self>) {
        {
            let mut progress = self.progress();
            let Progress::NothingQueued = *progress else {
                return;
            };
            *progress = Progress::Waiting(Instant::now());
        }
        // Weak, so that a queue dropped meanwhile isn't reported.
        let watch = Arc::downgrade(self);
        let after = self.after;
        let waiter = std::thread::Builder::new()
            .name("main-thread queue watch".into())
            .spawn(move || {
                std::thread::sleep(after);
                if let Some(watch) = watch.upgrade() {
                    watch.report_if_nothing_ran();
                }
            });
        if let Err(error) = waiter {
            tracing::debug!("the main-thread queue is not watched: {error}");
        }
    }

    fn report_if_nothing_ran(&self) {
        let waited = {
            let mut progress = self.progress();
            let Progress::Waiting(queued) = *progress else {
                return;
            };
            *progress = Progress::Reported(queued);
            queued.elapsed()
        };
        // With the lock released: the report may use the queue.
        (self.report)(Stall::NothingRuns { waited });
    }

    /// The queue starts to run closures, or drops them because it is shut
    /// down.
    pub(super) fn is_over(&self, ran: bool) {
        let before = std::mem::replace(&mut *self.progress(), Progress::Ran);
        if let (Progress::Reported(queued), true) = (before, ran) {
            (self.report)(Stall::RunsAfterAll {
                waited: queued.elapsed(),
            });
        }
    }
}

impl MainThreadQueue {
    /// Calls `report` when a closure has been queued for `after` and the
    /// queue has never run one: something said it would be pumped, and it is
    /// not. A game that is still loading looks the same, so `report` is
    /// called again, with [`Stall::RunsAfterAll`], if the queue does get to
    /// run. Each is reported once.
    ///
    /// Only the time to the first closure that runs is watched; a queue that
    /// has run is never reported. Work the queue refused is not waited for.
    /// Set this up along with the pump, before work is queued: the time
    /// counts from the first closure queued after this call, or from this
    /// call for one queued before it. Calling it again replaces the report.
    ///
    /// `report` runs on a thread of its own the first time and on the main
    /// thread the second.
    ///
    /// ```
    /// use std::time::Duration;
    /// use hao_runtime::dispatch::{MainThreadQueue, Stall};
    ///
    /// static QUEUE: MainThreadQueue = MainThreadQueue::new();
    ///
    /// QUEUE.on_stall(Duration::from_secs(5), |stall| match stall {
    ///     Stall::NothingRuns { waited } => eprintln!(
    ///         "nothing has run the queue for {} s: does the game call Player.Update?",
    ///         waited.as_secs(),
    ///     ),
    ///     Stall::RunsAfterAll { waited } => {
    ///         eprintln!("the queue runs after all, {} s late", waited.as_secs())
    ///     }
    ///     other => eprintln!("the queue: {other:?}"),
    /// });
    /// ```
    pub fn on_stall(&self, after: Duration, report: impl Fn(Stall) + Send + Sync + 'static) {
        let watch = Arc::new(StallWatch {
            after,
            report: Box::new(report),
            progress: Mutex::new(Progress::NothingQueued),
        });
        let mut state = self.state();
        if state.has_run || state.shut_down {
            return;
        }
        let already_queued = !state.jobs.is_empty();
        state.stall_watch = Some(watch.clone());
        drop(state);
        if already_queued {
            watch.took_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const SOON: Duration = Duration::from_millis(1);
    /// More than any test machine takes to get to a report that is due.
    const PATIENCE: Duration = Duration::from_secs(20);
    /// Long enough after `SOON` for a report that should not come.
    const A_WHILE: Duration = Duration::from_millis(100);

    /// A pumped queue and what its watch reports.
    fn watched(after: Duration) -> (MainThreadQueue, mpsc::Receiver<Stall>) {
        let queue = MainThreadQueue::new();
        queue.mark_pump_installed();
        let (sender, reports) = mpsc::channel();
        queue.on_stall(after, move |stall| {
            let _ = sender.send(stall);
        });
        (queue, reports)
    }

    #[test]
    fn a_queue_nothing_runs_is_reported_once_and_so_is_its_first_run() {
        let (queue, reports) = watched(SOON);
        for _ in 0..3 {
            queue.queue(|| ()).unwrap();
        }
        let first = reports.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(first, Stall::NothingRuns { waited } if waited >= SOON));
        assert!(reports.recv_timeout(A_WHILE).is_err());
        queue.run_pending();
        let second = reports.try_recv().unwrap();
        assert!(matches!(second, Stall::RunsAfterAll { waited } if waited >= SOON));
        queue.queue(|| ()).unwrap();
        queue.run_pending();
        assert!(reports.recv_timeout(A_WHILE).is_err());
    }

    #[test]
    fn a_queue_that_runs_is_not_reported() {
        let (queue, reports) = watched(Duration::from_millis(50));
        // A pump with nothing to run says nothing about the queue's work.
        queue.run_pending();
        queue.queue(|| ()).unwrap();
        queue.run_pending();
        assert!(reports.recv_timeout(A_WHILE).is_err());
        // Nor is it later, when a report is asked for again.
        let (sender, reports) = mpsc::channel();
        queue.on_stall(SOON, move |stall| {
            let _ = sender.send(stall);
        });
        queue.queue(|| ()).unwrap();
        assert!(reports.recv_timeout(A_WHILE).is_err());
    }

    #[test]
    fn a_closure_the_queue_refused_is_not_waited_for() {
        let queue = MainThreadQueue::new();
        let (sender, reports) = mpsc::channel();
        queue.on_stall(SOON, move |stall| {
            let _ = sender.send(stall);
        });
        assert!(queue.queue(|| ()).is_err());
        assert!(reports.recv_timeout(A_WHILE).is_err());
        // The next one it takes is.
        queue.mark_pump_installed();
        queue.queue(|| ()).unwrap();
        assert!(reports.recv_timeout(PATIENCE).is_ok());
    }

    #[test]
    fn a_closure_queued_before_the_watch_is_waited_for() {
        let queue = MainThreadQueue::new();
        queue.mark_pump_installed();
        queue.queue(|| ()).unwrap();
        let (sender, reports) = mpsc::channel();
        queue.on_stall(SOON, move |stall| {
            let _ = sender.send(stall);
        });
        assert!(reports.recv_timeout(PATIENCE).is_ok());
    }

    #[test]
    fn a_queue_that_is_shut_down_or_dropped_is_not_reported() {
        let (queue, reports) = watched(Duration::from_millis(50));
        queue.queue(|| ()).unwrap();
        queue.shut_down();
        assert!(reports.recv_timeout(A_WHILE).is_err());
        let (queue, reports) = watched(Duration::from_millis(50));
        queue.queue(|| ()).unwrap();
        drop(queue);
        assert!(reports.recv_timeout(A_WHILE).is_err());
    }
}
