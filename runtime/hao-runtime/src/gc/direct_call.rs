//! Whether a thread can call the runtime, and the state it is in while it
//! calls a managed method through its code pointer.

use crate::{Error, Result, Runtime};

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

    /// Runs `work` while the collector neither moves nor frees an object
    /// whose address `work` has in a local variable, and returns what it
    /// returned. For native code that has to go from handles to addresses
    /// and back in several steps, such as
    /// [`invoke_method`](Self::invoke_method) between reading its arguments'
    /// addresses and rooting its result.
    ///
    /// - On Mono the calling thread counts as running managed code for the
    ///   length of `work`: a collection waits for it, and scans its stack for
    ///   what may be addresses. Calls into the runtime made by `work` are
    ///   part of the same stretch, so an address read before one is good
    ///   after it.
    /// - On CoreCLR only a thread in cooperative mode is waited for, and only
    ///   until its next safe point. In a raw detour (see
    ///   [`gc_mode`](crate::gc_mode)) `work` just runs, and an address is good
    ///   until `work` calls managed code. A thread outside managed code
    ///   cannot be held to anything: that is an error and `work` does not
    ///   run. [`ObjectHandle::with_pinned_address`] holds one object from any
    ///   thread.
    ///
    /// `work` must not wait for another thread that may itself be waiting
    /// for a collection (one that allocates, say): neither would ever go on.
    ///
    /// ```no_run
    /// use hao_runtime::{InvokeArg, MethodHandle, ObjectHandle, Result, Runtime};
    ///
    /// /// `player.Give(item)` through `mono_runtime_invoke`, for what it returns.
    /// fn give(
    ///     runtime: &Runtime,
    ///     give: MethodHandle,
    ///     player: &ObjectHandle,
    ///     item: &ObjectHandle,
    /// ) -> Result<ObjectHandle> {
    ///     runtime.with_objects_held(|| {
    ///         let player = player.target_address()?;
    ///         let item = [InvokeArg::Object(item.target_address()?)];
    ///         // SAFETY: `Give` is a method of the player and takes one item. The addresses, and
    ///         // the result's, are good until this closure returns.
    ///         unsafe {
    ///             let given = runtime.invoke_method(give, player, &item)?;
    ///             ObjectHandle::from_object_address(runtime, given)
    ///         }
    ///     })?
    /// }
    /// ```
    ///
    /// [`ObjectHandle::with_pinned_address`]: crate::ObjectHandle::with_pinned_address
    pub fn with_objects_held<R>(&self, work: impl FnOnce() -> R) -> Result<R> {
        if !self.0.can_hold_objects() {
            return Err(Error::Other(
                "objects cannot be held on a CoreCLR thread outside managed code: use \
                 ObjectHandle::with_pinned_address"
                    .into(),
            ));
        }
        Ok(self.in_managed_code(work))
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
