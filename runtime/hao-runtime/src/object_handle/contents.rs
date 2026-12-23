//! Reaching into the object behind a handle without holding its address: a
//! reference field read or written, the elements of a collection, and whether
//! two handles name one object.
//!
//! Each of these would otherwise start from
//! [`ObjectHandle::target_address`], and on a thread outside cooperative mode
//! the collector can move the object between that read and the use. Here the
//! object is taken out of the handle where the collector cannot move it
//! unseen (inside managed code on CoreCLR, on the attached thread's stack on
//! Mono), and whatever comes out is rooted in a new handle before the call
//! returns.
//!
//! ```no_run
//! use hao_runtime::{ObjectHandle, Result, Runtime};
//!
//! /// Moves `class Game.Node { Node Next; … }`'s `Next` of `node` one along:
//! /// `node.Next = node.Next.Next`. Says whether the list ended there.
//! fn skip_next(runtime: &Runtime, node: &ObjectHandle) -> Result<bool> {
//!     let next = runtime.field_offset("Game", "Game.Node", "Next")?;
//!     // SAFETY: `node` is a `Game.Node`, as is what its `Next` holds, and
//!     // `next` is the offset of that field, which holds a `Game.Node`.
//!     unsafe {
//!         let skipped = node.read_object_field(next)?;
//!         if skipped.is_null() {
//!             return Ok(true);
//!         }
//!         let after = skipped.read_object_field(next)?;
//!         node.write_object_field(next, &after)?;
//!         Ok(after.is_null())
//!     }
//! }
//!
//! /// The index of `wanted` among the elements of the collection `items`.
//! fn position(items: &ObjectHandle, wanted: &ObjectHandle) -> Result<Option<usize>> {
//!     for (index, element) in items.enumerate_objects(1024)?.iter().enumerate() {
//!         if element.is_same_object(wanted)? {
//!             return Ok(Some(index));
//!         }
//!     }
//!     Ok(None)
//! }
//! ```
//!
//! On CoreCLR a thread in cooperative mode can make these calls once
//! [`Runtime::warm_try_call`](crate::Runtime::warm_try_call) has run.

use super::ObjectHandle;
use crate::{Error, Result};

impl ObjectHandle {
    /// Reads the reference-typed field at `field_offset` bytes from the start
    /// of the handle's object, as
    /// [`Runtime::field_offset`](crate::Runtime::field_offset) gives it, and
    /// returns a new handle to the object the field holds: a null handle for
    /// a field holding `null`.
    ///
    /// The field is read inside managed code on CoreCLR, and on Mono from the
    /// object while its address is on the attached thread's stack; either way
    /// what it holds is rooted before a collection can run. A null handle has
    /// no fields: that is [`Error::Memory`].
    ///
    /// An element of an array of references is a field in this sense, at the
    /// offset of the array's first element plus the index times the size of a
    /// reference; [`enumerate_objects`](Self::enumerate_objects) reads them
    /// all without the caller knowing the layout.
    ///
    /// # Safety
    /// Nothing checks the offset. It is the offset of a field of the
    /// handle's object (of its class or of a base class) whose type is a
    /// reference type: a class, an interface, an array, a string or `object`.
    /// The offset of an integer, a float, a pointer or a struct field makes
    /// the runtime treat arbitrary bits as an object reference, and an offset
    /// past the object's end reads another object's memory.
    pub unsafe fn read_object_field(&self, field_offset: usize) -> Result<ObjectHandle> {
        if self.raw == 0 {
            return Err(Error::Memory("field read through a null handle".into()));
        }
        self.runtime.attach_thread();
        let raw = unsafe { self.runtime.0.read_object_field(self.raw, field_offset) }?;
        Ok(ObjectHandle {
            raw,
            runtime: self.runtime.clone(),
        })
    }

    /// Stores the object behind `value` (`null` for a null handle) in the
    /// reference-typed field at `field_offset` bytes from the start of the
    /// handle's object.
    ///
    /// The store goes through the collector's write barrier: on CoreCLR it is
    /// a reference store made by managed code, on Mono
    /// `mono_gc_wbarrier_set_field`. A plain write of the address into the
    /// field would not: a generational collector that is never told an old
    /// object now points at a young one frees the young one under it.
    /// A null handle has no fields: that is [`Error::Memory`]. A Mono without
    /// the barrier function is [`Error::UnsupportedOnBackend`].
    ///
    /// # Safety
    /// As for [`read_object_field`](Self::read_object_field), and the object
    /// behind `value` is of a type the field's declared type accepts: nothing
    /// checks the assignment, and managed code reading the field afterwards
    /// trusts its declared type.
    pub unsafe fn write_object_field(
        &self,
        field_offset: usize,
        value: &ObjectHandle,
    ) -> Result<()> {
        if self.raw == 0 {
            return Err(Error::Memory("field write through a null handle".into()));
        }
        self.runtime.attach_thread();
        unsafe {
            self.runtime
                .0
                .write_object_field(self.raw, field_offset, value.raw)
        }
    }

    /// Walks the handle's object as a `System.Collections.IEnumerable` (an
    /// array, a `List<T>`, any collection) and returns a handle to each
    /// element, in order, stopping after `limit` elements. A `null` element
    /// is a null handle, and an element of a value type comes boxed, as the
    /// non-generic enumerator gives it. A null handle has no elements.
    ///
    /// On CoreCLR the whole walk runs inside managed code, which roots each
    /// element before returning; an object that is not enumerable, or an
    /// exception from its enumerator, is [`Error::Managed`], and no handle is
    /// made. On Mono the enumerator is driven from the attached thread and
    /// each element rooted as it is produced.
    ///
    /// The walk allocates in the runtime, so pick a `limit` that bounds it:
    /// an enumerable with no end is walked `limit` elements deep.
    pub fn enumerate_objects(&self, limit: usize) -> Result<Vec<ObjectHandle>> {
        if self.raw == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        self.runtime.attach_thread();
        let raw_handles = self.runtime.0.enumerate_object_handles(self.raw, limit)?;
        let handles = raw_handles.into_iter().map(|raw| ObjectHandle {
            raw,
            runtime: self.runtime.clone(),
        });
        Ok(handles.collect())
    }

    /// Whether this handle and `other` name the same object
    /// (`Object.ReferenceEquals`): two objects that compare equal are not the
    /// same object, and two null handles are.
    ///
    /// Both objects are read out of their handles and compared inside managed
    /// code on CoreCLR, and on the attached thread's stack on Mono, so the
    /// answer does not depend on where a collection moved either.
    pub fn is_same_object(&self, other: &ObjectHandle) -> Result<bool> {
        if self.raw == other.raw {
            return Ok(true);
        }
        self.runtime.attach_thread();
        self.runtime.0.is_same_object(self.raw, other.raw)
    }
}
