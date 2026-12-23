//! How a typed storage location holds a value: a store narrows an `int32` to
//! a small integer element or field (`(byte)300` is `44`), rounds a float to
//! `float32`, and widens an `int32` to a native or 64-bit integer; a load
//! extends what it reads as its opcode says (`ldelem.i1` sign-extends,
//! `ldelem.u1` zero-extends).

use hao::dotnet::il::OpCode;
use hao::dotnet::signature::{PrimitiveType, TypeSig};

use crate::value::{FloatWidth, Value};

/// `value` as a location of primitive type `primitive` holds it. A value of
/// another kind (a reference, an unknown) is itself.
pub(crate) fn stored_as_primitive(value: Value, primitive: PrimitiveType) -> Value {
    use PrimitiveType as P;
    match (primitive, value) {
        (P::I1, Value::I32(v)) => Value::I32(v as i8 as i32),
        (P::U1 | P::Boolean, Value::I32(v)) => Value::I32(v as u8 as i32),
        (P::I2, Value::I32(v)) => Value::I32(v as i16 as i32),
        (P::U2 | P::Char, Value::I32(v)) => Value::I32(v as u16 as i32),
        (P::I1 | P::U1 | P::Boolean | P::I2 | P::U2 | P::Char | P::I4 | P::U4, Value::I64(v)) => {
            stored_as_primitive(Value::I32(v as i32), primitive)
        }
        // An `int32` stored to a native or 64-bit integer is sign-extended.
        (P::I8 | P::U8 | P::I | P::U, Value::I32(v)) => Value::I64(v as i64),
        (P::R4, Value::F64(v, _)) => Value::F64(v as f32 as f64, FloatWidth::R4),
        (P::R8, Value::F64(v, _)) => Value::F64(v, FloatWidth::R8),
        (_, value) => value,
    }
}

/// `value` as a location of type `ty` holds it (see
/// [`stored_as_primitive`]); a non-primitive type holds it unchanged.
pub(crate) fn stored_as(value: Value, ty: &TypeSig) -> Value {
    match primitive_of(ty) {
        Some(primitive) => stored_as_primitive(value, primitive),
        None => value,
    }
}

/// The primitive a signature stands for, through custom modifiers
/// (`modreq(IsVolatile) int32`).
fn primitive_of(ty: &TypeSig) -> Option<PrimitiveType> {
    match ty {
        TypeSig::Primitive(p) => Some(*p),
        TypeSig::Modified { ty, .. } => primitive_of(ty),
        TypeSig::ValueType(_)
        | TypeSig::Class(_)
        | TypeSig::GenericInst { .. }
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::FnPtr(_)
        | TypeSig::Pinned(_)
        | TypeSig::Var(_)
        | TypeSig::MVar(_) => None,
    }
}

/// The element or pointee type a typed array or pointer access names by its
/// opcode: `stelem.i1` stores an `int8`, `ldind.u2` reads a `uint16`. `None`
/// for the reference and token-typed forms.
pub(crate) fn access_primitive(op: OpCode) -> Option<PrimitiveType> {
    use OpCode as O;
    use PrimitiveType as P;
    Some(match op {
        O::Ldelem_I1 | O::Ldind_I1 | O::Stelem_I1 | O::Stind_I1 => P::I1,
        O::Ldelem_U1 | O::Ldind_U1 => P::U1,
        O::Ldelem_I2 | O::Ldind_I2 | O::Stelem_I2 | O::Stind_I2 => P::I2,
        O::Ldelem_U2 | O::Ldind_U2 => P::U2,
        O::Ldelem_I4 | O::Ldind_I4 | O::Stelem_I4 | O::Stind_I4 => P::I4,
        O::Ldelem_U4 | O::Ldind_U4 => P::U4,
        O::Ldelem_I8 | O::Ldind_I8 | O::Stelem_I8 | O::Stind_I8 => P::I8,
        O::Ldelem_I | O::Ldind_I | O::Stelem_I | O::Stind_I => P::I,
        O::Ldelem_R4 | O::Ldind_R4 | O::Stelem_R4 | O::Stind_R4 => P::R4,
        O::Ldelem_R8 | O::Ldind_R8 | O::Stelem_R8 | O::Stind_R8 => P::R8,
        _ => return None,
    })
}

/// `value` as a typed load (`ldelem.*`, `ldind.*`) pushes it: extended from
/// the width the opcode reads. Any other opcode pushes it unchanged.
pub(crate) fn loaded_by(op: OpCode, value: Value) -> Value {
    match access_primitive(op) {
        Some(primitive) => stored_as_primitive(value, primitive),
        None => value,
    }
}

/// The type a store writes `value` at: the location's own type when it is
/// known (`stelem.i1` into a `byte[]` stores a `uint8`), else the opcode's.
pub(crate) fn store_to(op: OpCode, location: Option<&TypeSig>, value: Value) -> Value {
    match location {
        Some(ty) if primitive_of(ty).is_some() => stored_as(value, ty),
        _ => loaded_by(op, value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_integers_narrow_and_extend() {
        assert_eq!(
            stored_as_primitive(Value::I32(300), PrimitiveType::U1),
            Value::I32(44)
        );
        assert_eq!(
            stored_as_primitive(Value::I32(200), PrimitiveType::I1),
            Value::I32(-56)
        );
        assert_eq!(
            loaded_by(OpCode::Ldelem_U2, Value::I32(-1)),
            Value::I32(0xFFFF)
        );
        assert_eq!(loaded_by(OpCode::Ldind_I, Value::I32(-1)), Value::I64(-1));
        assert_eq!(
            loaded_by(OpCode::Ldelem_R4, Value::F64(0.1, FloatWidth::R8)),
            Value::F64(0.1f32 as f64, FloatWidth::R4)
        );
        let byte_array = TypeSig::Primitive(PrimitiveType::U1);
        assert_eq!(
            store_to(OpCode::Stelem_I1, Some(&byte_array), Value::I32(-1)),
            Value::I32(255)
        );
        assert_eq!(store_to(OpCode::Stelem_Ref, None, Value::Null), Value::Null);
    }
}
