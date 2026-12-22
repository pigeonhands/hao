//! Typed access to a managed object's instance fields by name.
//!
//! A [`FieldOf<T>`] names a field by its declaring type and resolves its byte
//! offset once (via [`Runtime::field_offset`], Mono's
//! `mono_field_get_offset`), caching it in a [`OnceLock`]. [`bind`](FieldOf::bind)
//! then produces a [`Field<T>`](hao_runtime::memory::Field) pointing at that
//! field inside a given object, so a mod reads and writes it as a typed value
//! (`f.bind(rt, obj)?.set(value)`) instead of hand-picking `read_u32` /
//! `write_u32` against a raw offset.
//!
//! Declare one with the [`field!`](crate::field!) macro, naming the declaring
//! type by a [`UnityType`](crate::unity::UnityType) (or any
//! [`hao::TypeRegistry`]) variant:
//!
//! ```no_run
//! mod demo {
//!     use hao_mono_unity::field;
//!     use hao_mono_unity::field::FieldOf;
//!     use hao_mono_unity::Vector3;
//!     use hao_mono_unity::unity::UnityType;
//!     use hao_runtime::{Result, Runtime};
//!
//!     static LOCAL_SCALE: FieldOf<Vector3> = field!(UnityType::Transform, "m_LocalScale");
//!
//!     /// # Safety
//!     /// `transform` must be a live `UnityEngine.Transform`.
//!     pub unsafe fn set_scale(rt: &Runtime, transform: usize, scale: Vector3) -> Result<()> {
//!         unsafe { LOCAL_SCALE.bind(rt, transform) }?.set(scale)
//!     }
//! }
//! ```

use std::marker::PhantomData;
use std::sync::OnceLock;

use hao_runtime::memory::Field;
use hao_runtime::{Result, Runtime};

/// An instance field named by its declaring type, resolved to a byte offset on
/// first use and cached. Declare these with [`field!`](crate::field!).
pub struct FieldOf<T> {
    /// The assembly the declaring type lives in, e.g. `"UnityEngine.CoreModule"`.
    pub assembly: &'static str,
    /// Full name of the declaring managed type, e.g. `"UnityEngine.Transform"`.
    pub type_name: &'static str,
    /// The managed field name, e.g. `"m_LocalScale"`.
    pub field: &'static str,
    offset: OnceLock<usize>,
    // Only an offset is stored; the `fn() -> T` keeps `FieldOf` `Send + Sync`
    // (usable in a `static`) for any `T`.
    _marker: PhantomData<fn() -> T>,
}

impl<T: Copy> FieldOf<T> {
    /// A field that isn't resolved yet; usable in a `static`. Prefer the
    /// [`field!`](crate::field!) macro, which fills `assembly`/`type_name` from a
    /// [`hao::TypeRegistry`] variant.
    pub const fn new(assembly: &'static str, type_name: &'static str, field: &'static str) -> Self {
        Self {
            assembly,
            type_name,
            field,
            offset: OnceLock::new(),
            _marker: PhantomData,
        }
    }

    /// The field's byte offset within its object, resolved in the loaded
    /// assembly on the first call and cached after that.
    pub fn offset(&self, rt: &Runtime) -> Result<usize> {
        if let Some(&off) = self.offset.get() {
            return Ok(off);
        }
        let off = rt.field_offset(self.assembly, self.type_name, self.field)?;
        let _ = self.offset.set(off);
        Ok(off)
    }

    /// A [`Field<T>`](hao_runtime::memory::Field) pointing at this field inside
    /// `object` (a managed object address). Use its guarded `get`/`set`, or its
    /// unguarded `read`/`write` when the object is known live.
    ///
    /// # Safety
    /// `object` must be an instance of the declaring type (or a stale, unmapped
    /// address, which the guarded accessors report), as for
    /// [`Field::new`](hao_runtime::memory::Field::new).
    pub unsafe fn bind(&self, rt: &Runtime, object: usize) -> Result<Field<T>> {
        Ok(unsafe { Field::new(object, self.offset(rt)?) })
    }
}

/// Declares a [`FieldOf<T>`] naming its declaring type by a
/// [`hao::TypeRegistry`] variant (such as [`UnityType`](crate::unity::UnityType))
/// rather than a raw assembly/type string. The element type `T` is taken from
/// the binding's declared type.
///
/// ```no_run
/// use hao_mono_unity::{field, Vector3};
/// use hao_mono_unity::field::FieldOf;
/// use hao_mono_unity::unity::UnityType;
/// static LOCAL_SCALE: FieldOf<Vector3> = field!(UnityType::Transform, "m_LocalScale");
/// ```
#[macro_export]
macro_rules! field {
    ($ty:path, $name:literal) => {
        $crate::field::FieldOf::new($ty.module(), $ty.full_name(), $name)
    };
}
