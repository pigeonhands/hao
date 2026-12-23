//! Where an instance field sits in its object, read from the runtime's field
//! descriptor.

use std::ffi::c_void;

use super::{
    method_cache::{MethodLookup, MethodQuery},
    wide, CoreClr,
};
use crate::error::{Error, Result};

/// The two packed words of the runtime's field descriptor (`FieldDesc`) that
/// follow its enclosing-type pointer: the same layout on every CoreCLR this
/// backend hosts.
pub(super) struct FieldDescriptor {
    /// Member token (24 bits), then flags; bit 24 marks a static field.
    flags: u32,
    /// The offset (27 bits) from the first instance field, then the type code.
    offset_and_type: u32,
}

impl FieldDescriptor {
    const STATIC: u32 = 1 << 24;
    const OFFSET_MASK: u32 = (1 << 27) - 1;
    /// The largest real offset; the few values above it mark a field the
    /// runtime has not placed (yet, or at all).
    const LAST_REAL_OFFSET: u32 = Self::OFFSET_MASK - 6;

    /// # Safety
    /// `descriptor` is a live field descriptor (a `RuntimeFieldHandle.Value`).
    pub(super) unsafe fn read(descriptor: *const c_void) -> Self {
        let words = (descriptor as *const u8).add(size_of::<usize>()) as *const u32;
        Self {
            flags: words.read_unaligned(),
            offset_and_type: words.add(1).read_unaligned(),
        }
    }

    /// The field's offset from the object's address: its
    /// [`offset_in_fields`](Self::offset_in_fields) plus the object header
    /// (the method-table pointer) the instance fields follow.
    fn instance_offset(&self) -> Option<usize> {
        Some(self.offset_in_fields()? + size_of::<usize>())
    }

    /// The field's offset from the first instance field, which is its offset
    /// in the value of a struct. `None` for a static or unplaced field.
    pub(super) fn offset_in_fields(&self) -> Option<usize> {
        let offset = self.offset_and_type & Self::OFFSET_MASK;
        if self.flags & Self::STATIC != 0 || offset > Self::LAST_REAL_OFFSET {
            return None;
        }
        Some(offset as usize)
    }
}

impl CoreClr {
    /// The byte offset of instance `field` of `type_name` (in a loaded
    /// `assembly`) from the start of an object of that type, so the field is at
    /// `object_address + offset`.
    ///
    /// The field is found by reflection (`Type.GetField`, so a field declared
    /// on a base class is looked up on that base class), and its offset read
    /// from the runtime's field descriptor. Errors for a static field, which
    /// has no place in an object.
    pub fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        let query = MethodQuery {
            lookup: MethodLookup::Field,
            assembly,
            type_name,
            method: field,
            leading_parameter_types: "",
        };
        let descriptor = self.cached_method(
            query,
            || {
                let type_name_w = wide(type_name);
                let field_w = wide(field);
                let asm_w = wide(assembly);
                Ok(unsafe {
                    (self.loader()?.get_field_from_loaded)(
                        type_name_w.as_ptr(),
                        field_w.as_ptr(),
                        asm_w.as_ptr(),
                    )
                })
            },
            || {
                Error::NotFound(format!(
                    "field {}::{} in loaded assembly \"{}\"",
                    type_name, field, assembly
                ))
            },
        )?;
        let descriptor = unsafe { FieldDescriptor::read(descriptor) };
        descriptor.instance_offset().ok_or_else(|| {
            Error::NotFound(format!(
                "an instance offset for {}::{}: the field is static or has no fixed place",
                type_name, field
            ))
        })
    }
}
