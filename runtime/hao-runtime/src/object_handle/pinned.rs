//! Holding the object behind a handle in place, so that its address can be
//! used from native code.
//!
//! An [`ObjectHandle`] keeps its object alive but lets the collector move it,
//! which is why [`ObjectHandle::target_address`] is only good under the
//! conditions it lists. Two things here make an address that stays good:
//!
//! - [`ObjectHandle::pin`] makes a pinning GC handle and returns a
//!   [`PinnedObjectHandle`], whose [`address`](PinnedObjectHandle::address)
//!   holds until it is dropped. CoreCLR only pins objects without references
//!   in them this way; for the rest it is [`Error::NotPinnable`];
//! - [`ObjectHandle::with_pinned_address`] holds any object in place for the
//!   length of one closure call.
//!
//! ```no_run
//! use hao_runtime::{ObjectHandle, Result, Runtime};
//!
//! /// Fills the `byte[]` behind `buffer` from native code. The first element
//! /// of an array is 16 bytes into it on a 64-bit CoreCLR.
//! fn fill(buffer: &ObjectHandle, bytes: &[u8]) -> Result<()> {
//!     let pinned = buffer.pin()?;
//!     let first_element = (pinned.address() + 16) as *mut u8;
//!     // SAFETY: the array is at least `bytes.len()` long and cannot move or
//!     // die while `pinned` lives.
//!     unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), first_element, bytes.len()) };
//!     Ok(())
//! }
//!
//! /// Reads the `int` field at `field_offset` of any object, a class
//! /// instance included.
//! fn read_int(object: &ObjectHandle, field_offset: usize) -> Result<i32> {
//!     // SAFETY: the object cannot move while the closure runs.
//!     object.with_pinned_address(|address| unsafe {
//!         ((address + field_offset) as *const i32).read()
//!     })
//! }
//! ```
//!
//! # What can be pinned
//!
//! On CoreCLR a pinning handle is `GCHandle.Alloc(object, GCHandleType.Pinned)`,
//! which the runtime only allows for an object with no references in it and
//! a fixed layout: a string, an array of primitives or of structs made of
//! primitives, a boxed such struct. An ordinary class instance and an array
//! of references are refused. [`ObjectHandle::with_pinned_address`] has no
//! such limit: the object is held by a `pinned` local variable of a managed
//! method that calls the closure, and the runtime does not move what a
//! running method's pinned local refers to, whatever its type. That lasts
//! only as long as the method runs, which is why it takes a closure.
//!
//! On Mono both are `mono_gchandle_new` with pinning on, for any object.
//!
//! Pinning gets in the collector's way: it has to work around every pinned
//! object. Pin for as short a time as the address is needed.

use std::{any::Any, ffi::c_void, panic::AssertUnwindSafe};

use super::ObjectHandle;
use crate::{Error, Result};

/// A GC handle that holds its object in place as well as alive, made by
/// [`ObjectHandle::pin`]. The object can move again once this is dropped.
#[derive(Debug)]
pub struct PinnedObjectHandle {
    pinning: ObjectHandle,
    address: usize,
}

impl PinnedObjectHandle {
    /// The address of the object, 0 for `null`: what
    /// [`ObjectHandle::target_address`] reports, and here it stays the
    /// object's address until this handle is dropped. Fields are at the
    /// offsets [`Runtime::field_offset`](crate::Runtime::field_offset) gives.
    pub fn address(&self) -> usize {
        self.address
    }

    /// The pinning handle as an [`ObjectHandle`] to the same object, for the
    /// calls that take one.
    pub fn handle(&self) -> &ObjectHandle {
        &self.pinning
    }
}

/// What [`pinned_callback`] is given: the closure to call, and where to put
/// a panic it ends in.
struct PinnedCall<'a> {
    use_address: &'a mut dyn FnMut(usize),
    panic: Option<Box<dyn Any + Send>>,
}

/// Called by the runtime with the object held in place at `address`.
///
/// On CoreCLR managed code calls this the way it calls any native function,
/// so the thread is outside managed code while it runs, even underneath a
/// raw detour. A panic must not unwind into the managed caller: it is kept
/// for [`ObjectHandle::with_pinned_address`] to resume.
unsafe extern "C" fn pinned_callback(context: *mut c_void, address: usize) {
    let _mode = crate::gc_mode::PreemptiveScope::enter();
    // SAFETY: `context` is the `PinnedCall` `with_pinned` passed, which
    // outlives the call.
    let call = unsafe { &mut *(context as *mut PinnedCall<'_>) };
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| (call.use_address)(address)));
    call.panic = outcome.err();
}

impl ObjectHandle {
    /// Makes a second handle to the object that also holds it in place, so
    /// that [`PinnedObjectHandle::address`] stays its address until that
    /// handle is dropped. This handle is unchanged. Pinning a null handle
    /// gives a null one, at address 0.
    ///
    /// CoreCLR pins only an object with no references in it (see the
    /// [module docs](self)): for any other, such as an ordinary class
    /// instance, this is [`Error::NotPinnable`], and
    /// [`with_pinned_address`](Self::with_pinned_address) is the way to hold
    /// it. Mono pins any object.
    ///
    /// A separate type rather than a kind of [`ObjectHandle`]: only a pinned
    /// handle has an address worth keeping, and code that needs one says so
    /// in its signature.
    pub fn pin(&self) -> Result<PinnedObjectHandle> {
        if self.raw == 0 {
            return Ok(PinnedObjectHandle {
                pinning: Self::null(&self.runtime),
                address: 0,
            });
        }
        self.runtime.attach_thread();
        let (raw, address) = self.runtime.0.pin_object(self.raw)?;
        Ok(PinnedObjectHandle {
            pinning: ObjectHandle {
                raw,
                runtime: self.runtime.clone(),
            },
            address,
        })
    }

    /// Calls `use_address` with the address of the handle's object (0 for a
    /// null handle) while the runtime holds the object in place, and returns
    /// what it returned. The address is the object's for as long as
    /// `use_address` runs and no longer. Any object can be held this way, on
    /// both runtimes.
    ///
    /// `use_address` may call back into the runtime, and collections may run
    /// meanwhile: they leave the object where it is. On CoreCLR the closure
    /// runs outside managed code, like a function managed code calls through
    /// a P/Invoke, also when this is called from a raw detour. A panic in
    /// the closure is resumed once the runtime's frames have returned.
    pub fn with_pinned_address<R>(&self, use_address: impl FnOnce(usize) -> R) -> Result<R> {
        let mut use_address = Some(use_address);
        let mut returned = None;
        self.with_pinned(&mut |address| {
            if let Some(use_address) = use_address.take() {
                returned = Some(use_address(address));
            }
        })?;
        returned.ok_or_else(|| Error::Other("the runtime did not call back with the object".into()))
    }

    /// Calls `use_address` once with the object's address while the object
    /// is held in place.
    fn with_pinned(&self, use_address: &mut dyn FnMut(usize)) -> Result<()> {
        if self.raw == 0 {
            use_address(0);
            return Ok(());
        }
        self.runtime.attach_thread();
        let mut call = PinnedCall {
            use_address,
            panic: None,
        };
        let context = &mut call as *mut PinnedCall<'_> as *mut c_void;
        // SAFETY: `pinned_callback` takes this context, which lives until the
        // call below returns.
        let outcome = unsafe {
            self.runtime
                .0
                .with_pinned_object(self.raw, pinned_callback, context)
        };
        if let Some(panic) = call.panic.take() {
            std::panic::resume_unwind(panic);
        }
        outcome
    }
}
