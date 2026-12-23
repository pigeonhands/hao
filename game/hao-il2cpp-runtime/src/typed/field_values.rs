//! Reading and writing a field whose type is only known at run time.

use native::{DataModel, Type, Value};

use super::{
    native_value::{is_same_type, read_native, ValueStorage},
    NativeKind,
};
use crate::{field_object::FieldPlace, Field, Object, Ptr, Result};

impl Field {
    /// The C type the field's value is stored as, and what the value is.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, NativeKind};
    /// use native::Type;
    ///
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let health = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?;
    ///     // private float _current;
    ///     let current = health.field("_current")?.value_type()?;
    ///     assert_eq!(current, (Type::F32, NativeKind::Float));
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::NoNativeLayout`](crate::Error::NoNativeLayout) for a type
    /// with no C layout this crate can work out.
    pub fn value_type(&self) -> Result<(Type, NativeKind)> {
        // SAFETY: the field's own type.
        unsafe {
            let field_type = (self.il2cpp.api.il2cpp_field_get_type)(self.ptr);
            self.il2cpp.value_type_and_kind(field_type)
        }
    }

    /// Reads this field of `object`, or of the class for a static field,
    /// whose `object` is ignored. The value is of the type
    /// [`value_type`](Self::value_type) gives: a whole struct, an enum as
    /// its underlying integer, and the address of an object, which is null
    /// for none.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Field, Object};
    ///
    /// /// Shows any field of `object`.
    /// fn show(field: &Field, object: Object) -> hao_il2cpp_runtime::Result<()> {
    ///     // SAFETY: `object` is an instance of the field's class.
    ///     let value = unsafe { field.read_value(Some(object)) }?;
    ///     println!("{} {} = {value:?}", field.type_name(), field.name());
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::Value`](crate::Error::Value) for an instance field when
    /// `object` is `None` or null, and the errors of
    /// [`value_type`](Self::value_type).
    ///
    /// # Safety
    /// `object` must be a live instance of the field's class, and the
    /// calling thread one the runtime knows
    /// ([`Il2Cpp::attach_thread`](crate::Il2Cpp::attach_thread)).
    pub unsafe fn read_value(&self, object: Option<Object>) -> Result<Value> {
        let place = self.place(object)?;
        let (native_type, _) = self.value_type()?;
        match place {
            FieldPlace::Class => {
                let mut storage = ValueStorage::new(native_type.size());
                // SAFETY: a static field, whose value is as long as its type.
                unsafe {
                    (self.il2cpp.api.il2cpp_field_static_get_value)(self.ptr, storage.address());
                    read_native(&native_type, storage.address())
                }
            }
            // SAFETY: by this function's contract the field is there.
            FieldPlace::Object { address, .. } => unsafe { read_native(&native_type, address) },
        }
    }

    /// Writes this field of `object`, or of the class for a static field,
    /// whose `object` is ignored. Exactly the field's own bytes are written.
    ///
    /// `value` must have the type [`value_type`](Self::value_type) gives,
    /// and is not converted. An object is stored by its address, as
    /// [`write_object`](Self::write_object) does.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, Object};
    /// use native::{StructValue, Type, Value};
    ///
    /// /// Moves the spawn point, a `Vector3`, up by ten.
    /// fn raise(il2cpp: &'static Il2Cpp, level: Object) -> hao_il2cpp_runtime::Result<()> {
    ///     let spawn = il2cpp.class("Assembly-CSharp", "Game", "Level")?.field("_spawn")?;
    ///     // SAFETY: `level` is a `Level`.
    ///     let Value::Struct(mut position) = (unsafe { spawn.read_value(Some(level)) }?) else {
    ///         return Ok(());
    ///     };
    ///     let height = position.field(1).ok().and_then(|y| y.as_f64()).unwrap_or(0.0);
    ///     let _ = position.set_field(1, Value::F32(height as f32 + 10.0));
    ///     // SAFETY: as above.
    ///     unsafe { spawn.write_value(Some(level), &position.into()) }
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::Value`](crate::Error::Value) for a value of another type or
    /// size, for an instance field when `object` is `None` or null, and for
    /// a constant; and the errors of [`value_type`](Self::value_type).
    ///
    /// # Safety
    /// As for [`read_value`](Self::read_value). An object `value` is or
    /// refers to must be null or a live object of the type that belongs
    /// there.
    pub unsafe fn write_value(&self, object: Option<Object>, value: &Value) -> Result<()> {
        let (native_type, kind) = self.value_type()?;
        if !is_same_type(&value.ty(), &native_type) {
            return Err(self.wrong_value(format_args!(
                "a {} ({native_type}), not a {}",
                self.type_name(),
                value.ty()
            )));
        }
        if let (NativeKind::Object, Value::Ptr(address)) = (kind, value) {
            // SAFETY: by this function's contract.
            return unsafe { self.write_object(object, Object(*address)) };
        }
        match self.writable_place(object)? {
            FieldPlace::Class => {
                let argument = match value {
                    // The runtime takes a pointer itself, as it does an object.
                    Value::Ptr(address) => *address,
                    _ => value.as_ptr().cast_mut(),
                };
                // SAFETY: a static field, given a value of its type.
                unsafe { (self.il2cpp.api.il2cpp_field_static_set_value)(self.ptr, argument) };
            }
            FieldPlace::Object { object, address } => {
                // SAFETY: by this function's contract the field is there, and
                // the value has its type.
                unsafe { value.write_to(address) };
                if let Value::Struct(value) = value {
                    // The collector is told of each reference in the struct.
                    // It does no harm to tell it of another pointer.
                    for (offset, scalar) in value.ty().scalars(DataModel::host()) {
                        if scalar == Type::Pointer {
                            let slot = address.wrapping_byte_add(offset).cast::<Ptr>();
                            // SAFETY: a pointer inside the field just written.
                            unsafe {
                                self.il2cpp
                                    .store_object(object, slot, slot.read_unaligned())
                            };
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
