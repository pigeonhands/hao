//! Zero-initialized defaults: `default(T)` for fields, locals, `newarr` elements and `initobj`.

use std::rc::Rc;

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::signature::{PrimitiveType, TypeSig};

use super::array::elem_sig;
use super::object::{Object, ObjectState};
use super::{Boxed, BoxedType, FloatWidth, Value};

impl Value {
    /// `default(T)` for `T` = `ty`, as the CLR zero-initializes a field or
    /// local of that type: `0`, `0.0`, `null`, or a fresh instance of an
    /// in-module struct. [`Value::Unknown`] for a type not modeled.
    ///
    /// ```
    /// use hao::dotnet::signature::TypeSig;
    /// use hao_vm::Value;
    ///
    /// assert_eq!(Value::default_of(&TypeSig::INT32), Value::I32(0));
    /// assert_eq!(Value::default_of(&TypeSig::STRING), Value::Null);
    /// ```
    pub fn default_of(ty: &TypeSig) -> Value {
        zero_default(ty)
    }

    /// This value as assigning it stores it: an instance of a struct is
    /// copied, so a later write to one copy isn't seen through the other;
    /// anything else (a scalar, or a reference) is itself.
    #[inline]
    pub fn value_copy(self) -> Value {
        match self {
            Value::Object(object) => Value::Object(copy_of_struct(object)),
            other => other,
        }
    }

    /// `value` boxed as `ty`.
    pub fn boxed(ty: BoxedType, value: Value) -> Value {
        Value::Boxed(Rc::new(Boxed { ty, value }))
    }

    /// The struct inside a box of an in-module value type.
    pub fn boxed_object(&self) -> Option<&Object> {
        match self {
            Value::Boxed(b) => match &b.value {
                Value::Object(o) => Some(o),
                _ => None,
            },
            _ => None,
        }
    }

    /// The value inside a box, or the value itself if it isn't one.
    pub fn unboxed(&self) -> &Value {
        match self {
            Value::Boxed(b) => &b.value,
            other => other,
        }
    }
}

/// The zero-initialized element of a `newarr <ty>` array: integer zero of the
/// right width for a primitive, `0.0` for a float, `null` for a reference type.
/// A value-type element of an in-module struct starts as `I32(0)`, a placeholder
/// that the first `ldelema` access promotes to a struct object in place; an
/// external value type we can't model starts as [`Value::Unknown`].
pub(crate) fn element_default(ty: &TypeDefOrRef) -> Value {
    use hao::prelude::well_known::{SystemType as S, TypeName, WellKnown};
    match ty {
        // An in-module enum is its underlying integer (`long`-backed: `I64`).
        TypeDefOrRef::TypeDef(td) if td.get().is_enum() => crate::enums::underlying(ty)
            .map(|p| zero_default(&TypeSig::Primitive(p)))
            .unwrap_or(Value::Unknown),
        TypeDefOrRef::TypeDef(td) => {
            if td.get().is_value_type() {
                Value::I32(0)
            } else {
                Value::Null
            }
        }
        TypeDefOrRef::TypeRef(r) => match r.get().well_known() {
            Some(WellKnown::System(st)) => match st {
                S::Boolean
                | S::Char
                | S::SByte
                | S::Byte
                | S::Int16
                | S::UInt16
                | S::Int32
                | S::UInt32 => Value::I32(0),
                S::Int64 | S::UInt64 | S::IntPtr | S::UIntPtr => Value::I64(0),
                S::Single => Value::F64(0.0, FloatWidth::R4),
                S::Double => Value::F64(0.0, FloatWidth::R8),
                other if other.is_value_type() => {
                    crate::BclValue::zero_of(ty).map_or(Value::Unknown, Value::Bcl)
                }
                _ => Value::Null,
            },
            Some(wk) if !wk.is_value_type() => Value::Null,
            _ => Value::Unknown,
        },
        TypeDefOrRef::TypeSpec(spec) => match &spec.get().signature {
            TypeSig::Var(_) | TypeSig::MVar(_) => Value::Unknown,
            sig => zero_default(sig),
        },
    }
}

/// The zero value `initobj <ty>` stores: a fresh instance of an in-module
/// struct, otherwise the type's zero (see [`zero_default`]).
pub(crate) fn type_default(ty: &TypeDefOrRef) -> Value {
    zero_default(&TypeSig::of_type(ty))
}

/// The CLR zero-initialized default for a field of type `ty`: `0` for integers
/// (and `bool`/`char`), `0.0` for floating point, `null` for reference types,
/// and [`Value::Unknown`] for anything not modeled (structs, pointers, generics).
pub(crate) fn zero_default(ty: &TypeSig) -> Value {
    use PrimitiveType as P;
    match ty {
        TypeSig::Primitive(p) => match p {
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => Value::I32(0),
            P::I8 | P::U8 | P::I | P::U => Value::I64(0),
            P::R4 => Value::F64(0.0, FloatWidth::R4),
            P::R8 => Value::F64(0.0, FloatWidth::R8),
            P::String | P::Object => Value::Null,
            P::Void | P::TypedByRef => Value::Unknown,
        },
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => Value::Null,
        // An in-module value-type field zero-initializes to a fresh struct whose
        // own fields default lazily — modeled as an object, like a value-type
        // array element. (An external struct can't be modeled: `Unknown`.)
        // An in-module enum is its underlying integer.
        TypeSig::ValueType(ty @ TypeDefOrRef::TypeDef(td)) if td.get().is_enum() => {
            crate::enums::underlying(ty)
                .map(|p| zero_default(&TypeSig::Primitive(p)))
                .unwrap_or(Value::Unknown)
        }
        TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => ObjectState::new(td.clone()).into_object(),
        // An instance of an in-module generic struct, which keeps its
        // arguments for its fields' defaults and its methods.
        TypeSig::GenericInst { generic, args } => match &**generic {
            // An enum nested in a generic type is generic itself
            // (`Outer<T>.Flags`): still its underlying integer.
            TypeSig::ValueType(ty @ TypeDefOrRef::TypeDef(td)) if td.get().is_enum() => {
                crate::enums::underlying(ty)
                    .map(|p| zero_default(&TypeSig::Primitive(p)))
                    .unwrap_or(Value::Unknown)
            }
            TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => {
                let mut state = ObjectState::new(td.clone());
                state.type_args = args.clone();
                state.into_object()
            }
            TypeSig::Class(_) => Value::Null,
            TypeSig::ValueType(ty) if crate::intrinsics::wraps_task(ty) => Value::Null,
            // A struct of another assembly; nothing but a class or a value
            // type is generic.
            _ => Value::Unknown,
        },
        // A builder, awaiter or awaitable wraps a task: `default` wraps none.
        TypeSig::ValueType(ty) if crate::intrinsics::wraps_task(ty) => Value::Null,
        // A primitive named by its type (`valuetype System.IntPtr`), or a BCL
        // struct held by value: `DateTime`, `TimeSpan`.
        TypeSig::ValueType(ty) => match elem_sig(ty) {
            Some(primitive @ TypeSig::Primitive(_)) => zero_default(&primitive),
            _ => crate::BclValue::zero_of(ty).map_or(Value::Unknown, Value::Bcl),
        },
        // Pointers, modified types and unresolved generic parameters aren't
        // modeled.
        TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::FnPtr(_)
        | TypeSig::Pinned(_)
        | TypeSig::Modified { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_) => Value::Unknown,
    }
}

/// `object` itself, or a copy of it when it is an instance of a struct.
fn copy_of_struct(object: Object) -> Object {
    if !object.borrow().is_value_type() {
        return object;
    }
    let copy = object.borrow().copy_value();
    Rc::new(std::cell::RefCell::new(copy))
}
