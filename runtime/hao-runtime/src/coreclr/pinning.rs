//! Holding a handle's object in place, through the loader's pinning helpers
//! (see [`crate::coreclr::loader::pin_helpers`]).

use std::ffi::c_void;

use super::{CoreClr, LOADER_ASSEMBLY};
use crate::coreclr::loader::pin_helpers::{CLASS as PIN_HELPERS, PIN_DURING, PIN_OBJECT};
use crate::error::{Error, Result};

/// The JIT entry points of the loader's pinning helpers.
pub(super) struct PinHelperEntries {
    pin_object: usize,
    pin_during: usize,
}

impl CoreClr {
    /// The pinning helpers' entry points, compiled on first use. A thread in
    /// cooperative mode cannot look them up, so there they have to have been
    /// compiled already (by [`warm_try_call`](Self::warm_try_call)).
    pub(super) fn pin_helpers(&self) -> Result<&PinHelperEntries> {
        if let Some(entries) = self.pin_helpers.get() {
            return Ok(entries);
        }
        if crate::gc_mode::is_cooperative() {
            return Err(Error::Other(
                "this call needs Runtime::warm_try_call to have run before the thread entered \
                 cooperative mode"
                    .into(),
            ));
        }
        let entry = |name: &str| -> Result<usize> {
            Ok(self.method_pointer(LOADER_ASSEMBLY, PIN_HELPERS, name)? as usize)
        };
        let entries = PinHelperEntries {
            pin_object: entry(PIN_OBJECT)?,
            pin_during: entry(PIN_DURING)?,
        };
        // Compiled here, so that freeing a pinning handle needs no lookup.
        self.warm_free_handle()?;
        Ok(self.pin_helpers.get_or_init(|| entries))
    }

    /// A pinning `GCHandle` to the target of the `GCHandle` `handle`, and the
    /// target's address, which holds until that handle is freed. The
    /// `ArgumentException` the runtime throws for an object it does not pin
    /// is [`Error::NotPinnable`].
    pub fn pin_object(&self, handle: isize) -> Result<(isize, usize)> {
        let entry = self.pin_helpers()?.pin_object;
        let pinning = match self.call_on_handle(entry, handle, &[]) {
            Ok(pinning) => pinning as isize,
            Err(Error::Managed { type_name, message })
                if type_name == "System.ArgumentException" =>
            {
                return Err(Error::NotPinnable(message));
            }
            Err(other) => return Err(other),
        };
        match self.handle_target_address(pinning) {
            Ok(address) => Ok((pinning, address)),
            Err(error) => {
                self.free_handle(pinning)?;
                Err(error)
            }
        }
    }

    /// Calls `callback(context, address)` from a managed method that holds
    /// the target of the `GCHandle` `handle` in a pinned local, at `address`.
    ///
    /// # Safety
    /// `callback` is sound to call with `context`.
    pub unsafe fn with_pinned_object(
        &self,
        handle: isize,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        let entry = self.pin_helpers()?.pin_during;
        self.call_on_handle(entry, handle, &[callback as usize as u64, context as u64])
            .map(drop)
    }
}
