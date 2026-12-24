//! The entry point that throws a kept exception again (see
//! [`crate::coreclr::loader::rethrow_helper`]).

use super::{CoreClr, LOADER_ASSEMBLY};
use crate::coreclr::loader::rethrow_helper::RETHROW;
use crate::error::{Error, Result};

impl CoreClr {
    /// `Hao.Loader::Rethrow`'s entry point, compiled on first use. A thread
    /// in cooperative mode cannot look it up, so there it has to have been
    /// compiled already (by [`warm_try_call`](Self::warm_try_call)).
    pub fn rethrow_entry(&self) -> Result<usize> {
        if let Some(&entry) = self.rethrow.get() {
            return Ok(entry);
        }
        if crate::gc_mode::is_cooperative() {
            return Err(Error::Other(
                "Runtime::rethrow_entry needs Runtime::warm_try_call to have run before the \
                 thread entered cooperative mode"
                    .into(),
            ));
        }
        let entry = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", RETHROW)? as usize;
        Ok(*self.rethrow.get_or_init(|| entry))
    }
}
