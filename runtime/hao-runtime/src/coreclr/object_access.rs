//! What a handle's object holds, through the loader's object helpers (see
//! [`crate::coreclr::loader::object_helpers`]): a reference field read and written,
//! two handles compared and an enumerable's elements rooted.

use std::ffi::c_void;

use super::{free_cotask, CoreClr, LOADER_ASSEMBLY};
use crate::coreclr::loader::object_helpers::{
    CLASS as OBJECT_HELPERS, ENUMERATE_HANDLES, READ_OBJECT_FIELD, SAME_OBJECT, WRITE_OBJECT_FIELD,
};
use crate::error::{Error, Result};

/// The JIT entry points of the loader's object helpers.
pub(super) struct ObjectHelperEntries {
    read_object_field: usize,
    write_object_field: usize,
    same_object: usize,
    enumerate_handles: usize,
}

/// The most elements one walk roots: the helper sizes its buffer of handles
/// with an `int` byte count.
const MAX_ENUMERATED: usize = i32::MAX as usize / size_of::<isize>();

impl CoreClr {
    /// The object helpers' entry points, compiled on first use. A thread in
    /// cooperative mode cannot look them up, so there they have to have been
    /// compiled already (by [`warm_try_call`](Self::warm_try_call)).
    pub(super) fn object_helpers(&self) -> Result<&ObjectHelperEntries> {
        if let Some(entries) = self.object_helpers.get() {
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
            Ok(self.method_pointer(LOADER_ASSEMBLY, OBJECT_HELPERS, name)? as usize)
        };
        let entries = ObjectHelperEntries {
            read_object_field: entry(READ_OBJECT_FIELD)?,
            write_object_field: entry(WRITE_OBJECT_FIELD)?,
            same_object: entry(SAME_OBJECT)?,
            enumerate_handles: entry(ENUMERATE_HANDLES)?,
        };
        // Compiled here, so that freeing the handles these make needs no lookup.
        self.warm_free_handle()?;
        Ok(self.object_helpers.get_or_init(|| entries))
    }

    /// A new `GCHandle` to what the reference field at `field_offset` of the
    /// target of the `GCHandle` `handle` holds, read inside managed code.
    pub fn read_object_field(&self, handle: isize, field_offset: usize) -> Result<isize> {
        let entry = self.object_helpers()?.read_object_field;
        self.call_on_handle_returning_handle(entry, handle, &[field_offset as u64])
    }

    /// Stores the target of the `GCHandle` `value` in the reference field at
    /// `field_offset` of the target of the `GCHandle` `handle`, as a managed
    /// reference store.
    pub fn write_object_field(
        &self,
        handle: isize,
        field_offset: usize,
        value: isize,
    ) -> Result<()> {
        let entry = self.object_helpers()?.write_object_field;
        self.call_on_handle(entry, handle, &[field_offset as u64, value as u64])
            .map(drop)
    }

    /// Whether two `GCHandle`s, each live or 0, have the same target.
    pub fn is_same_object(&self, first: isize, second: isize) -> Result<bool> {
        let entry = self.object_helpers()?.same_object;
        Ok(self.try_call(entry, &[first as u64, second as u64])? != 0)
    }

    /// A new `GCHandle` to each of the first `limit` elements of the
    /// `IEnumerable` behind the `GCHandle` `handle`, made inside managed code.
    pub fn enumerate_object_handles(&self, handle: isize, limit: usize) -> Result<Vec<isize>> {
        let entry = self.object_helpers()?.enumerate_handles;
        let limit = limit.min(MAX_ENUMERATED) as u64;
        let mut count: i64 = 0;
        let count_out = &mut count as *mut i64 as u64;
        let buffer = self.call_on_handle(entry, handle, &[limit, count_out])? as *mut isize;
        if buffer.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: the helper allocated `buffer` with `Marshal.AllocCoTaskMem`
        // and wrote `count` handles to it.
        unsafe {
            let handles = std::slice::from_raw_parts(buffer, count as usize).to_vec();
            free_cotask(buffer as *mut c_void);
            Ok(handles)
        }
    }
}
