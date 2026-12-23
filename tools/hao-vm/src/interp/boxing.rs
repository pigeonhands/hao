//! `box` and `unbox.any`: a value-type value boxed into an object that keeps
//! its type, and the checked unboxing back out of it.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::Instruction;
use hao::dotnet::signature::{PrimitiveType, SigComparer};
use hao::prelude::well_known::{SystemType, WellKnown};

use super::{casts, constrained};
use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::value::{BoxedType, Value};

/// The type `box`/`unbox.any` of `ty` names, when it is a value type it can
/// tell: a primitive of `System`, or an enum or struct by name. `None` for a
/// generic type (`!!T`, `Nullable<T>`), whose instantiation isn't known here.
pub(super) fn boxed_type(ty: &TypeDefOrRef) -> Option<BoxedType> {
    match ty {
        TypeDefOrRef::TypeSpec(_) => None,
        TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) => {
            if let Some(WellKnown::System(system)) = ty.well_known() {
                let primitive = PrimitiveType::from_clr_name(&ty.name())
                    .filter(|p| !matches!(p, PrimitiveType::String | PrimitiveType::Object));
                if let Some(primitive) = primitive {
                    return Some(BoxedType::Primitive(primitive));
                }
                // `System.Object`, `System.String` and the like aren't boxed.
                if matches!(system, SystemType::Object | SystemType::String) {
                    return None;
                }
            }
            Some(BoxedType::ValueType(ty.clone()))
        }
    }
}

/// Whether a value boxed as `boxed` is exactly a `target`, as `isinst` and
/// `castclass` test: `None` when that depends on a type not visible here.
pub(super) fn is_exactly(boxed: &BoxedType, target: &BoxedType) -> Option<bool> {
    match (boxed, target) {
        (BoxedType::Primitive(a), BoxedType::Primitive(b)) => Some(a == b),
        (BoxedType::ValueType(a), BoxedType::ValueType(b)) => {
            Some(SigComparer::default().eq_type_def_or_ref(a, b))
        }
        // A primitive is never an enum or struct, and the reverse.
        (BoxedType::Primitive(_), BoxedType::ValueType(_))
        | (BoxedType::ValueType(_), BoxedType::Primitive(_)) => Some(false),
    }
}

/// Whether `unbox.any` of a value boxed as `boxed` to `target` succeeds. The
/// runtime also unboxes an enum as its underlying type, and the reverse.
fn unboxes_as(boxed: &BoxedType, target: &BoxedType) -> Option<bool> {
    let underlying = |ty: &BoxedType| match ty {
        BoxedType::Primitive(p) => Some(*p),
        BoxedType::ValueType(t) => crate::enums::underlying(t),
    };
    if is_exactly(boxed, target) == Some(true) {
        return Some(true);
    }
    match (underlying(boxed), underlying(target)) {
        (Some(a), Some(b)) => Some(a == b),
        // An enum or struct of another assembly: its underlying type isn't
        // known, so neither is whether it matches.
        _ => match (boxed, target) {
            (BoxedType::Primitive(_), BoxedType::Primitive(_)) => Some(false),
            (BoxedType::ValueType(_), _) | (_, BoxedType::ValueType(_)) => None,
        },
    }
}

/// `box T`: a scalar, a BCL struct held by value (`DateTime`), or a copy of
/// an in-module struct, becomes a box that remembers `T`. A reference or a
/// generic `T` stays as it is, and so does any value when `T` is a
/// reference type: boxing one is a no-op, and the reference may be null.
pub(super) fn box_value(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let target = casts::cast_target(insn)?;
    let value = emu.pop();
    if constrained::is_value_type(&target) == Some(false) {
        emu.push(value);
        return Some(());
    }
    let boxable = match &value {
        Value::I32(_) | Value::I64(_) | Value::F64(..) | Value::Bcl(_) | Value::Unknown => true,
        Value::Object(o) => o.borrow().is_value_type(),
        _ => false,
    };
    emu.push(match boxed_type(&target) {
        Some(ty) if boxable => Value::boxed(ty, value.value_copy()),
        _ => value,
    });
    Some(())
}

/// `unbox T`: a pointer to the value inside a box of `T`. A box of another
/// type throws `InvalidCastException`, a null `NullReferenceException`; a
/// value that isn't a box here (an unmodeled call's result) gives an unknown
/// pointer, which stops a run that follows it.
pub(super) fn unbox(insn: &Instruction, emu: &mut Emulator) -> Option<Unboxed> {
    let target = casts::cast_target(insn)?;
    let value = emu.pop();
    let pointer = match value {
        Value::Boxed(b) => {
            if let Some(target_ty) = boxed_type(&target) {
                if !unboxes_as(&b.ty, &target_ty)? {
                    return Some(Unboxed::Throw(exceptions::runtime(
                        SystemType::InvalidCastException,
                    )));
                }
            }
            Value::BoxRef(b)
        }
        Value::Null => {
            return Some(Unboxed::Throw(exceptions::runtime(
                SystemType::NullReferenceException,
            )))
        }
        _ => Value::Unknown,
    };
    emu.push(pointer);
    Some(Unboxed::Value)
}

/// The outcome of `unbox.any T`.
pub(super) enum Unboxed {
    /// The value, pushed.
    Value,
    /// The runtime throws this.
    Throw(Value),
}

/// `unbox.any T`: the boxed value when the box holds a `T`. A box of another
/// type throws `InvalidCastException`, as does a reference that isn't a box
/// (a string, an array, an instance of a class); a null throws
/// `NullReferenceException`. A bare scalar or struct standing for a box (an
/// unmodeled call's result) passes through. When `T` is a reference type,
/// `unbox.any T` is `castclass T`.
pub(super) fn unbox_any(insn: &Instruction, emu: &mut Emulator) -> Option<Unboxed> {
    let target = casts::cast_target(insn)?;
    let value = emu.pop();
    let invalid_cast = || Unboxed::Throw(exceptions::runtime(SystemType::InvalidCastException));
    if constrained::is_value_type(&target) == Some(false) {
        if !matches!(value, Value::Null | Value::Unknown) && !casts::instance_of(&value, &target)? {
            return Some(invalid_cast());
        }
        emu.push(value);
        return Some(Unboxed::Value);
    }
    let Some(target_ty) = boxed_type(&target) else {
        // A generic `T`: unbox to whatever the box holds.
        emu.push(value.unboxed().clone());
        return Some(Unboxed::Value);
    };
    match value {
        Value::Boxed(b) => match unboxes_as(&b.ty, &target_ty)? {
            true => emu.push(b.value.clone().value_copy()),
            false => {
                return Some(Unboxed::Throw(exceptions::runtime(
                    SystemType::InvalidCastException,
                )))
            }
        },
        Value::Null => {
            return Some(Unboxed::Throw(exceptions::runtime(
                SystemType::NullReferenceException,
            )))
        }
        // A reference that isn't a box of anything.
        Value::Str(_)
        | Value::Array(_)
        | Value::Native(_)
        | Value::Type(_)
        | Value::Encoding(_) => return Some(invalid_cast()),
        Value::Object(object) if !object.borrow().is_value_type() => return Some(invalid_cast()),
        other => emu.push(other),
    }
    Some(Unboxed::Value)
}
