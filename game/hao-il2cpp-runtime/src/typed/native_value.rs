//! Values in memory by the C type of their managed type, each at the size
//! the runtime gives it.

use std::ffi::c_void;

use native::{DataModel, Struct, StructValue, Type, Value};

use super::NativeKind;
use crate::{Error, Il2Cpp, Ptr, Result};

impl Il2Cpp {
    /// The C type a value of `il2cpp_type` is stored and passed as, and what
    /// it is. A struct's C type is as long as the runtime says its values
    /// are: one it can't describe at that length (its fields packed closer
    /// than C puts them) is an [`Error::NoNativeLayout`].
    ///
    /// # Safety
    /// `il2cpp_type` is a live `Il2CppType*` of this runtime.
    pub(super) unsafe fn value_type_and_kind(
        &self,
        il2cpp_type: Ptr,
    ) -> Result<(Type, NativeKind)> {
        // SAFETY: by this function's contract.
        let (native_type, kind) = unsafe { self.native_type_and_kind(il2cpp_type) }?;
        if kind == NativeKind::Struct {
            let mut alignment = 0u32;
            // SAFETY: a struct's type has a class, which gave the fields of
            // its C type.
            let size = unsafe {
                let class = (self.api.il2cpp_class_from_type)(il2cpp_type);
                (self.api.il2cpp_class_value_size)(class, &mut alignment)
            };
            if usize::try_from(size) != Ok(native_type.size()) {
                return Err(self.no_native_layout(il2cpp_type));
            }
        }
        Ok((native_type, kind))
    }
}

/// Whether a value of type `given` is one of type `wanted`. A struct needs
/// the same length and the same scalars in the same places, however its
/// fields were described.
pub(super) fn is_same_type(given: &Type, wanted: &Type) -> bool {
    match (given, wanted) {
        (Type::Struct(given_struct), Type::Struct(wanted_struct)) => {
            given == wanted
                || (given.size() == wanted.size()
                    && scalars_in_order(given_struct) == scalars_in_order(wanted_struct))
        }
        _ => given == wanted,
    }
}

fn scalars_in_order(of: &Struct) -> Vec<(usize, Type)> {
    let mut scalars = of.scalars(DataModel::host());
    scalars.sort_by_key(|(offset, scalar)| (*offset, scalar.size()));
    scalars
}

/// The value of type `native_type` at `address`. A struct's bytes are taken
/// as they are, those that no field describes too.
///
/// # Safety
/// `address` must be readable for the type's size.
pub(super) unsafe fn read_native(native_type: &Type, address: *const c_void) -> Result<Value> {
    let Type::Struct(struct_type) = native_type else {
        // SAFETY: by this function's contract.
        return Ok(unsafe { Value::read(native_type, address) });
    };
    let mut bytes = vec![0u8; native_type.size()];
    // SAFETY: as above; `bytes` has that size.
    unsafe {
        std::ptr::copy_nonoverlapping(address.cast::<u8>(), bytes.as_mut_ptr(), bytes.len());
    }
    StructValue::new(struct_type.clone(), bytes)
        .map(Value::Struct)
        .map_err(|error| Error::NoNativeLayout(error.to_string()))
}

/// Zeroed memory for values, at an alignment every C type is happy with.
pub(super) struct ValueStorage(Vec<u128>);

impl ValueStorage {
    /// Storage for one value of `size` bytes.
    pub(super) fn new(size: usize) -> Self {
        Self(vec![0; Self::words(size)])
    }

    /// How many words of storage a value of `size` bytes takes.
    fn words(size: usize) -> usize {
        size.div_ceil(size_of::<u128>()).max(1)
    }

    /// Adds `value` and gives how many bytes into the storage it is. What
    /// was there may move.
    pub(super) fn push(&mut self, value: &Value) -> usize {
        let start = self.0.len();
        self.0.resize(start + Self::words(value.ty().size()), 0);
        // SAFETY: the words just added have room for the value.
        unsafe { value.write_to(self.0.as_mut_ptr().add(start).cast()) };
        start * size_of::<u128>()
    }

    /// The address of the first value.
    pub(super) fn address(&mut self) -> *mut c_void {
        self.0.as_mut_ptr().cast()
    }
}
