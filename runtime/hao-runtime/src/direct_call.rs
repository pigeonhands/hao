//! The state a thread is in while it calls a managed method through its
//! code pointer.

use crate::Runtime;

impl Runtime {
    /// Runs `managed_work`, a call of a managed method through its code
    /// pointer, with the calling thread in the state the runtime expects of
    /// a thread running managed code. Mono keeps a host thread GC-safe at
    /// rest and has to be told (see `mono::gc_region`); CoreCLR's direct
    /// route is taken only by a thread that is in that state already.
    pub(crate) fn in_managed_code<R>(&self, managed_work: impl FnOnce() -> R) -> R {
        let mut managed_work = Some(managed_work);
        let mut returned = None;
        self.0.in_managed_code(&mut || {
            if let Some(managed_work) = managed_work.take() {
                returned = Some(managed_work());
            }
        });
        match returned {
            Some(returned) => returned,
            // A backend that did not run the work: run it as it is.
            None => (managed_work.take().expect("the work ran or is still here"))(),
        }
    }
}
