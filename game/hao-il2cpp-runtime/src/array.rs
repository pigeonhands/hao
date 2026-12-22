//! Single-dimensional managed arrays, read by element type.

use std::marker::PhantomData;

use crate::{Class, Error, Il2Cpp, Object, Result, ARRAY_HEADER_SIZE};

/// Where an array object keeps its length: after the object header (class
/// and monitor) and the bounds pointer.
const ARRAY_LENGTH_OFFSET: usize = 3 * std::mem::size_of::<usize>();

/// A managed single-dimensional array (`T[]`), possibly null, whose elements
/// are read as `T`: a primitive, a `#[repr(C)]` mirror of a managed struct,
/// or [`Object`] for an array of references.
///
/// ```no_run
/// use hao_il2cpp_runtime::{Array, Il2Cpp};
///
/// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
///     let bytes = il2cpp.byte_array(&[1, 2, 3])?;
///     // SAFETY: a `byte[]`, just made.
///     let bytes = unsafe { Array::<u8>::from_object(bytes) };
///     assert_eq!(bytes.len(), 3);
///     assert_eq!(bytes.get(1), Some(2));
///     assert_eq!(bytes.to_vec(), [1, 2, 3]);
///     Ok(())
/// }
/// ```
#[repr(transparent)]
pub struct Array<T> {
    object: Object,
    _elements: PhantomData<T>,
}

impl<T> Clone for Array<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Array<T> {}

impl<T> std::fmt::Debug for Array<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Array").field(&self.object).finish()
    }
}

impl<T: Copy> Array<T> {
    /// A new managed array of `element_class` holding a copy of `elements`,
    /// e.g. a `Vector3[]` to give a mesh.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Array, Il2Cpp};
    ///
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let int32 = il2cpp.class("mscorlib", "System", "Int32")?;
    ///     // SAFETY: an `int` is laid out as an `i32`.
    ///     let triangle = unsafe { Array::new(il2cpp, int32, &[0i32, 1, 2]) }?;
    ///     assert_eq!(triangle.to_vec(), [0, 1, 2]);
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Safety
    /// Values of `element_class` must be laid out as `T` in an array: a
    /// primitive or a `#[repr(C)]` mirror for a value type, [`Object`] (or a
    /// wrapper of one) for a reference type.
    pub unsafe fn new(il2cpp: &Il2Cpp, element_class: Class, elements: &[T]) -> Result<Self> {
        let array =
            unsafe { (il2cpp.api().il2cpp_array_new)(element_class.as_ptr(), elements.len()) };
        if array.is_null() {
            return Err(Error::NotFound(format!(
                "could not allocate a {}[]",
                element_class.name()
            )));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                elements.as_ptr().cast::<u8>(),
                array.cast::<u8>().add(ARRAY_HEADER_SIZE),
                std::mem::size_of_val(elements),
            );
        }
        Ok(Self {
            object: Object(array),
            _elements: PhantomData,
        })
    }

    /// `object` as an array of `T`.
    ///
    /// # Safety
    /// `object` must be null or a live single-dimensional array whose
    /// elements are laid out as `T`, and must stay alive while the returned
    /// value is used.
    pub unsafe fn from_object(object: Object) -> Self {
        Self {
            object,
            _elements: PhantomData,
        }
    }

    /// The array object.
    pub fn object(&self) -> Object {
        self.object
    }

    /// The number of elements; 0 for a null array.
    pub fn len(&self) -> usize {
        if self.object.is_null() {
            return 0;
        }
        // SAFETY: `from_object`'s caller vouched for a live array.
        unsafe { crate::read_field(self.object, ARRAY_LENGTH_OFFSET) }
    }

    /// Whether the array is null or has no elements.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The element at `index`, or `None` past the end.
    pub fn get(&self, index: usize) -> Option<T> {
        (index < self.len()).then(|| {
            // SAFETY: in bounds, and the elements are laid out as `T`.
            unsafe {
                crate::read_field(
                    self.object,
                    ARRAY_HEADER_SIZE + index * std::mem::size_of::<T>(),
                )
            }
        })
    }

    /// A copy of every element.
    pub fn to_vec(&self) -> Vec<T> {
        (0..self.len())
            .filter_map(|index| self.get(index))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An array object's memory: its header, then `elements`.
    fn array_memory<T: Copy>(elements: &[T]) -> Vec<usize> {
        let words = (ARRAY_HEADER_SIZE + std::mem::size_of_val(elements))
            .div_ceil(std::mem::size_of::<usize>());
        let mut memory = vec![0usize; words];
        memory[3] = elements.len();
        unsafe {
            std::ptr::copy_nonoverlapping(
                elements.as_ptr().cast::<u8>(),
                memory.as_mut_ptr().cast::<u8>().add(ARRAY_HEADER_SIZE),
                std::mem::size_of_val(elements),
            );
        }
        memory
    }

    #[test]
    fn elements_are_read_by_their_size() {
        let mut memory = array_memory(&[1.5f32, -2.0, 8.25]);
        let array =
            unsafe { Array::<f32>::from_object(Object::from_ptr(memory.as_mut_ptr().cast())) };
        assert_eq!(array.len(), 3);
        assert_eq!(array.get(2), Some(8.25));
        assert_eq!(array.get(3), None);
        assert_eq!(array.to_vec(), [1.5, -2.0, 8.25]);

        let mut memory = array_memory(&[7u8; 5]);
        let array =
            unsafe { Array::<u8>::from_object(Object::from_ptr(memory.as_mut_ptr().cast())) };
        assert_eq!(array.to_vec(), [7; 5]);
    }

    #[test]
    fn a_null_array_is_empty() {
        let array = unsafe { Array::<i32>::from_object(Object::NULL) };
        assert!(array.is_empty());
        assert_eq!(array.get(0), None);
        assert!(array.to_vec().is_empty());
    }
}
