//! Storing an object in a field.

use std::ffi::c_void;

use crate::{Error, Field, Il2Cpp, Il2CppString, Il2CppValue, Object, Ptr, Result};

/// `FIELD_ATTRIBUTE_LITERAL` in a field's flags: a `const`, which has no
/// storage.
const FIELD_LITERAL: i32 = 0x0040;

impl Field {
    /// Stores `value`, which may be null, in this field of `object`, or of
    /// the class for a static field, whose `object` is ignored.
    ///
    /// [`Field::write`] doesn't do for an object. A collector that works in
    /// steps while the game runs has to be told that an object it already
    /// looked at refers to another one, which it otherwise frees; and the
    /// runtime takes the value of a static field in another way when it is
    /// an object.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, Object};
    ///
    /// /// Gives `player` a new name.
    /// fn rename(il2cpp: &'static Il2Cpp, player: Object, name: &str) -> hao_il2cpp_runtime::Result<()> {
    ///     let field = il2cpp.class("Assembly-CSharp", "Game", "Player")?.field("_name")?;
    ///     let name = il2cpp.string(name)?;
    ///     // SAFETY: `player` is a `Player`, and `_name` a string.
    ///     unsafe { field.write_object(Some(player), name.as_object()) }
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::Value`] when the field doesn't hold an object, for an
    /// instance field when `object` is `None` or null, and for a constant.
    ///
    /// # Safety
    /// `object` must be a live instance of the field's class, `value` null
    /// or a live object of the field's type, and the calling thread one the
    /// runtime knows ([`Il2Cpp::attach_thread`]).
    pub unsafe fn write_object(&self, object: Option<Object>, value: Object) -> Result<()> {
        let api = &self.il2cpp.api;
        // SAFETY: the field's own type.
        let field_type = self
            .il2cpp
            .type_info(unsafe { (api.il2cpp_field_get_type)(self.ptr) });
        if !Object::matches(field_type) && !Il2CppString::matches(field_type) {
            return Err(self.wrong_value(format_args!("a {}, not an object", self.type_name())));
        }
        match self.writable_place(object)? {
            FieldPlace::Class => {
                // SAFETY: a static field of a reference type, for which the
                // runtime takes the object itself.
                unsafe { (api.il2cpp_field_static_set_value)(self.ptr, value.0) }
            }
            FieldPlace::Object { object, address } => {
                // SAFETY: by this function's contract `address` is that of
                // the field in `object`, and the field holds an object.
                unsafe { self.il2cpp.store_object(object, address.cast(), value.0) }
            }
        }
        Ok(())
    }

    /// Where the value of this field of `object` is.
    pub(crate) fn place(&self, object: Option<Object>) -> Result<FieldPlace> {
        if self.is_static() {
            return Ok(FieldPlace::Class);
        }
        match object {
            Some(object) if !object.is_null() => Ok(FieldPlace::Object {
                object,
                address: object
                    .0
                    .cast::<u8>()
                    .wrapping_add(self.offset())
                    .cast::<c_void>(),
            }),
            Some(_) | None => Err(self.wrong_value("an instance field, which takes an object")),
        }
    }

    /// [`place`](Self::place), for a value to be written there.
    pub(crate) fn writable_place(&self, object: Option<Object>) -> Result<FieldPlace> {
        // SAFETY: this is a field of the runtime.
        if unsafe { (self.il2cpp.api.il2cpp_field_get_flags)(self.ptr) } & FIELD_LITERAL != 0 {
            return Err(self.wrong_value("a constant, which can't be written"));
        }
        self.place(object)
    }

    /// The error for a value this field can't take or give: `reason` says
    /// what the field is.
    pub(crate) fn wrong_value(&self, reason: impl std::fmt::Display) -> Error {
        Error::Value(format!("field `{}` is {reason}", self.name()))
    }
}

/// Where a field's value is.
pub(crate) enum FieldPlace {
    /// With the class, for a static field. Only the runtime knows where.
    Class,
    /// In an object, at `address`.
    Object {
        object: Object,
        address: *mut c_void,
    },
}

impl Il2Cpp {
    /// Stores the reference `value` at `address`, which is in `object`, and
    /// tells the collector.
    ///
    /// # Safety
    /// `address` must be that of a reference (or pointer) inside the live
    /// object `object`, and `value` one it can hold.
    pub(crate) unsafe fn store_object(&self, object: Object, address: *mut Ptr, value: Ptr) {
        match self.api.il2cpp_gc_wbarrier_set_field {
            // SAFETY: by this function's contract.
            Some(set_field) => unsafe { set_field(object.0, address, value) },
            // A runtime without the function has a collector that stops the
            // game for all of its work, and needs no telling.
            // SAFETY: by this function's contract.
            None => unsafe { address.write_unaligned(value) },
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests;
