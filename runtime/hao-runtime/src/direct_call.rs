//! Whether a thread can call the runtime, and the state it is in while it
//! calls a managed method through its code pointer.

use crate::Runtime;

impl Runtime {
    /// Whether the calling thread can call managed methods right now.
    ///
    /// `false` only on a CoreCLR thread in cooperative mode
    /// ([`gc_mode::is_cooperative`](crate::gc_mode::is_cooperative), a raw
    /// detour) before [`warm_try_call`](Self::warm_try_call) has run: calls
    /// from there go through helpers it cannot compile itself. With them
    /// compiled the calls taking a handle, a string or integers work there; a
    /// method lookup still does not, and a
    /// [`call_with_handles`](Self::call_with_handles) needs its own shape
    /// warmed ([`warm_handle_call`](Self::warm_handle_call)).
    ///
    /// ```no_run
    /// use hao_runtime::{ObjectHandle, Result, Runtime};
    ///
    /// /// The player's level, or `None` in a detour that ran before start-up finished.
    /// fn level(runtime: &Runtime, get_level: usize, player: &ObjectHandle) -> Result<Option<i32>> {
    ///     if !runtime.can_call_here() {
    ///         return Ok(None);
    ///     }
    ///     // SAFETY: `get_level` is `int Player.get_Level()`.
    ///     let level = unsafe { runtime.call_on_handle(get_level, player, &[]) }?;
    ///     Ok(Some(level as i32))
    /// }
    /// ```
    pub fn can_call_here(&self) -> bool {
        self.0.can_call_here()
    }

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
