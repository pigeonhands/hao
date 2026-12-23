//! What is behind the address a `ref`, `out` or `in` parameter takes.

use native::Type;

use super::NativeKind;
use crate::{Error, Method, Result};

impl Method {
    /// The type of the variable that parameter `index` takes the address of,
    /// and what its value is; `None` for a parameter that is not passed by
    /// reference (`ref`, `out`, `in`). `this` is not counted.
    ///
    /// [`Method::native_arguments`] and [`Method::invoke_values`] know such a
    /// parameter as an address and no more. This is what has to be there:
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{InvokeValue, Method, Object};
    /// use native::Value;
    ///
    /// /// Calls `bool TryGetScore(out int score)`, or one with another number.
    /// ///
    /// /// # Safety
    /// /// `board` is an instance of the method's class.
    /// unsafe fn score(try_get_score: Method, board: Object) -> hao_il2cpp_runtime::Result<i64> {
    ///     let Some((number, _)) = try_get_score.by_ref_parameter_type(0)? else {
    ///         return Ok(0);
    ///     };
    ///     let mut score = [0u64; 1];
    ///     assert!(number.size() <= size_of_val(&score));
    ///     let address = score.as_mut_ptr().cast();
    ///     // SAFETY: the variable has room for the number the method puts there.
    ///     unsafe {
    ///         try_get_score.invoke_values(Some(board), &[InvokeValue::Native(Value::Ptr(address))])?;
    ///         Ok(Value::read(&number, address).as_i64().unwrap_or(0))
    ///     }
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::Signature`] when the method has no parameter `index`, and
    /// [`Error::NoNativeLayout`] for a type with no C layout this crate can
    /// work out.
    pub fn by_ref_parameter_type(&self, index: u32) -> Result<Option<(Type, NativeKind)>> {
        let api = self.il2cpp.api();
        if index >= self.parameter_count() {
            return Err(Error::Signature(format!(
                "{} has no parameter {index}",
                self.signature()
            )));
        }
        // SAFETY: the method has that parameter, whose type is the runtime's
        // for good.
        let parameter_type = unsafe { (api.il2cpp_method_get_param)(self.ptr, index) };
        // SAFETY: as above.
        if !unsafe { (api.il2cpp_type_is_byref)(parameter_type) } {
            return Ok(None);
        }
        // SAFETY: as above.
        let Some(class) = (unsafe { self.il2cpp.class_from_type(parameter_type) }) else {
            return Err(self.il2cpp.no_native_layout(parameter_type));
        };
        // SAFETY: a class of the runtime, whose own type is one passed by
        // value.
        unsafe {
            let variable_type = (api.il2cpp_class_get_type)(class.ptr);
            self.il2cpp.value_type_and_kind(variable_type)
        }
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typed::{element, fake_metadata::*};

    #[test]
    fn a_by_ref_parameter_is_the_address_of_a_value_of_its_type() {
        let void = primitive(element::VOID);
        let number = primitive_with_class(element::I2);
        let class = class_of("Player", false, &[], 0, 0);
        let stance = enum_of("Stance", element::U1);
        let parameters = [
            by_reference(number),
            by_reference(vector3()),
            by_reference(class),
            by_reference(stance),
            number,
        ];
        let method = method(true, &parameters, void);
        let behind = |index| method.by_ref_parameter_type(index).unwrap();
        assert_eq!(behind(0), Some((Type::I16, NativeKind::Integer)));
        let (position, kind) = behind(1).unwrap();
        assert_eq!((position.size(), kind), (12, NativeKind::Struct));
        assert_eq!(behind(2), Some((Type::Pointer, NativeKind::Object)));
        assert_eq!(behind(3), Some((Type::U8, NativeKind::Integer)));
        assert_eq!(behind(4), None);
        assert!(matches!(
            method.by_ref_parameter_type(5),
            Err(Error::Signature(_))
        ));
    }
}
