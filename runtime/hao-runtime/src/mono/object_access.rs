//! What a handle's object holds: a reference field read and written, two
//! handles compared and an enumerable's elements rooted.
//!
//! Each of these runs as managed code does (see `gc_region`), with the
//! calling thread GC-unsafe. Every object address stays in a local of that
//! thread from the moment it is read out of its handle (or returned by the
//! runtime) until it is used or rooted, and the collector scans the stack of
//! a GC-unsafe thread conservatively: it neither moves nor frees what it
//! finds there.

use super::{Mono, Ptr};
use crate::error::{cstring, Result};

impl Mono {
    /// The object behind a GC handle, null for 0.
    fn handle_target(&self, handle: isize) -> Ptr {
        match handle {
            0 => std::ptr::null_mut(),
            handle => unsafe { (self.api.gchandle_get_target)(handle as u32) },
        }
    }

    /// A new GC handle to what the reference field at `field_offset` of the
    /// object behind `handle` holds, 0 for `null`.
    ///
    /// # Safety
    /// `handle` is live and `field_offset` is a reference field of its object.
    pub(super) unsafe fn read_object_field(
        &self,
        handle: isize,
        field_offset: usize,
    ) -> Result<isize> {
        self.attach_thread();
        let object = self.handle_target(handle);
        // SAFETY: by this function's contract the field is inside the object,
        // which the local above keeps where it is.
        let held = unsafe { ((object as usize + field_offset) as *const Ptr).read() };
        let rooted = self.object_handle(held as u64);
        std::hint::black_box(object);
        Ok(rooted)
    }

    /// Stores the object behind `value` in the reference field at
    /// `field_offset` of the object behind `handle`, with
    /// `mono_gc_wbarrier_set_field`.
    ///
    /// # Safety
    /// `handle` is live, `value` is live or 0, and `field_offset` is a
    /// reference field of `handle`'s object that can hold `value`'s.
    pub(super) unsafe fn write_object_field(
        &self,
        handle: isize,
        field_offset: usize,
        value: isize,
    ) -> Result<()> {
        use crate::backend::RuntimeBackend;

        let set_field = self
            .api
            .gc_wbarrier_set_field
            .ok_or_else(|| self.unsupported("write_object_field"))?;
        self.attach_thread();
        let object = self.handle_target(handle);
        let stored = self.handle_target(value);
        let field = (object as usize + field_offset) as Ptr;
        // SAFETY: by this function's contract the field is inside the object.
        unsafe { set_field(object, field, stored) };
        std::hint::black_box((object, stored));
        Ok(())
    }

    /// Whether two GC handles, each live or 0, have the same target.
    pub(super) fn is_same_object(&self, first: isize, second: isize) -> Result<bool> {
        self.attach_thread();
        let (first, second) = (self.handle_target(first), self.handle_target(second));
        let same = first == second;
        std::hint::black_box((first, second));
        Ok(same)
    }

    /// Calls the parameterless `method` on `target` through its override for
    /// the object's class, reporting an exception as an error.
    ///
    /// # Safety
    /// `target` is a live object and `method` a method it implements.
    unsafe fn invoke_virtual_reporting(&self, target: Ptr, method: usize) -> Result<Ptr> {
        let concrete = unsafe { (self.api.object_get_virtual_method)(target, method as Ptr) };
        if concrete.is_null() {
            return Err(crate::Error::Managed {
                type_name: "System.InvalidCastException".into(),
                message: "the object does not implement the method".into(),
            });
        }
        let mut thrown: Ptr = std::ptr::null_mut();
        let result = unsafe {
            (self.api.runtime_invoke)(concrete, target, std::ptr::null_mut(), &mut thrown)
        };
        if !thrown.is_null() {
            return Err(self.thrown(thrown));
        }
        Ok(result)
    }

    /// Whether `object` implements `System.Collections.IEnumerable`. Taken to
    /// be so on a Mono that cannot be asked.
    ///
    /// # Safety
    /// `object` is a live object.
    unsafe fn is_enumerable(&self, object: Ptr) -> Result<bool> {
        let Some(isinst) = self.api.object_isinst else {
            return Ok(true);
        };
        let (namespace, name) = (cstring("System.Collections")?, cstring("IEnumerable")?);
        let class = unsafe {
            (self.api.class_from_name)((self.api.get_corlib)(), namespace.as_ptr(), name.as_ptr())
        };
        if class.is_null() {
            return Err(crate::Error::NotFound(
                "corlib type System.Collections.IEnumerable".into(),
            ));
        }
        Ok(!unsafe { isinst(object, class) }.is_null())
    }

    /// A new GC handle (0 for `null`) to each of the first `limit` elements
    /// of the `IEnumerable` behind `handle`, each rooted as the enumerator
    /// produces it. An exception from the enumerator frees the handles made
    /// so far and is the error.
    pub(super) fn enumerate_object_handles(
        &self,
        handle: isize,
        limit: usize,
    ) -> Result<Vec<isize>> {
        self.attach_thread();
        let methods = self.enum_methods()?;
        let mut handles = Vec::new();
        let walk = |handles: &mut Vec<isize>| -> Result<()> {
            let enumerable = self.handle_target(handle);
            if enumerable.is_null() {
                return Ok(());
            }
            // SAFETY: the object is live, and the three methods are those of
            // `IEnumerable` and `IEnumerator`.
            unsafe {
                if !self.is_enumerable(enumerable)? {
                    return Err(crate::Error::Managed {
                        type_name: "System.InvalidCastException".into(),
                        message: "the object is not a System.Collections.IEnumerable".into(),
                    });
                }
                let enumerator =
                    self.invoke_virtual_reporting(enumerable, methods.get_enumerator)?;
                if enumerator.is_null() {
                    return Ok(());
                }
                while handles.len() < limit {
                    // A boxed bool.
                    let moved = self.invoke_virtual_reporting(enumerator, methods.move_next)?;
                    if moved.is_null() || ((self.api.object_unbox)(moved) as *const u8).read() == 0
                    {
                        break;
                    }
                    let current = self.invoke_virtual_reporting(enumerator, methods.get_current)?;
                    handles.push(self.object_handle(current as u64));
                }
                std::hint::black_box((enumerable, enumerator));
            }
            Ok(())
        };
        match walk(&mut handles) {
            Ok(()) => Ok(handles),
            Err(error) => {
                for handle in handles.into_iter().filter(|&handle| handle != 0) {
                    unsafe { (self.api.gchandle_free)(handle as u32) };
                }
                Err(error)
            }
        }
    }
}
