//! Pinning GC handles.

use super::{Mono, Ptr};
use crate::error::Result;

impl Mono {
    /// A pinning GC handle (`mono_gchandle_new` with pinning on) to the
    /// object behind the live GC handle `handle`, and the object's address,
    /// which holds until that handle is freed. Mono pins any object.
    pub(super) fn pin_object(&self, handle: isize) -> Result<(isize, usize)> {
        self.attach_thread();
        // On the stack of this thread, which the caller made GC-unsafe: in
        // place until it is pinned.
        let object: Ptr = unsafe { (self.api.gchandle_get_target)(handle as u32) };
        let pinning = unsafe { (self.api.gchandle_new)(object, 1) };
        let address = std::hint::black_box(object) as usize;
        Ok((pinning as isize, address))
    }
}
