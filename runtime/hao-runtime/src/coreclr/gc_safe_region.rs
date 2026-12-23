//! Taking a thread out of managed code for a wait.

use std::ffi::c_void;

use super::CoreClr;
use crate::error::Result;

impl CoreClr {
    /// Calls `callback(context, 0)` with the calling thread outside managed
    /// code (in preemptive mode), where the collector does not wait for it.
    ///
    /// A thread not marked cooperative is there already. One that is (native
    /// code managed code jumped to) can only get there the way managed code
    /// does, by calling native code through a transition: the callback is
    /// called by the loader's pinning helper, holding nothing. That helper
    /// has to have been compiled already
    /// ([`warm_try_call`](Self::warm_try_call)).
    ///
    /// # Safety
    /// `callback` is sound to call with `context`.
    pub unsafe fn in_gc_safe_region(
        &self,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        if !crate::gc_mode::is_cooperative() {
            unsafe { callback(context, 0) };
            return Ok(());
        }
        // The null handle: the helper pins nothing and passes the address 0.
        unsafe { self.with_pinned_object(0, callback, context) }
    }
}
