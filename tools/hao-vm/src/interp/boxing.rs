//! `box` and `unbox.any`: a value-type value boxed into an object that keeps
//! its type, and the checked unboxing back out of it.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::Instruction;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::{SystemType, WellKnown};

use super::casts;
use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::value::{BoxedType, Value};

/// The type `box`/`unbox.any` of `ty` names, when it is a value type it can
/// tell: a primitive of `System`, or an enum or struct by name. `None` for a
/// generic type (`!!T`, `Nullable<T>`), whose instantiation isn't known here.
pub(super) fn boxed_type(ty: &TypeDefOrRef) -> Option<BoxedType> {
    match ty {
        TypeDefOrRef::TypeSpec(_) => None,
        _ => {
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

/// The primitive underlying an in-module enum, read from its `value__` field.
fn enum_underlying(ty: &TypeDefOrRef) -> Option<PrimitiveType> {
    let def = ty.resolve()?;
    let def = def.get();
    if !def
        .extends
        .as_ref()
        .is_some_and(|base| base.is_system_type(SystemType::Enum))
    {
        return None;
    }
    def.fields.iter().find_map(|f| {
        let f = f.get();
        match (f.is_static(), &f.signature.ty) {
            (false, TypeSig::Primitive(p)) => Some(*p),
            _ => None,
        }
    })
}

fn same_value_type(a: &TypeDefOrRef, b: &TypeDefOrRef) -> bool {
    match (a.resolve(), b.resolve()) {
        (Some(a), Some(b)) => a == b,
        _ => a.full_name() == b.full_name(),
    }
}

/// Whether a value boxed as `boxed` is exactly a `target`, as `isinst` and
/// `castclass` test: `None` when that depends on a type not visible here.
pub(super) fn is_exactly(boxed: &BoxedType, target: &BoxedType) -> Option<bool> {
    match (boxed, target) {
        (BoxedType::Primitive(a), BoxedType::Primitive(b)) => Some(a == b),
        (BoxedType::ValueType(a), BoxedType::ValueType(b)) => Some(same_value_type(a, b)),
        // A primitive is never an enum or struct, and the reverse.
        _ => Some(false),
    }
}

/// Whether `unbox.any` of a value boxed as `boxed` to `target` succeeds. The
/// runtime also unboxes an enum as its underlying type, and the reverse.
fn unboxes_as(boxed: &BoxedType, target: &BoxedType) -> Option<bool> {
    let underlying = |ty: &BoxedType| match ty {
        BoxedType::Primitive(p) => Some(*p),
        BoxedType::ValueType(t) => enum_underlying(t),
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
            _ => None,
        },
    }
}

/// `box T`: a scalar becomes a box that remembers `T`. A reference, an
/// in-module struct (already an object) or a generic `T` stays as it is.
pub(super) fn box_value(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let target = casts::cast_target(insn)?;
    let value = emu.pop();
    let scalar = matches!(
        value,
        Value::I32(_) | Value::I64(_) | Value::F64(..) | Value::Unknown
    );
    emu.push(match boxed_type(&target) {
        Some(ty) if scalar => Value::boxed(ty, value),
        _ => value,
    });
    Some(())
}

/// The outcome of `unbox.any T`.
pub(super) enum Unboxed {
    /// The value, pushed.
    Value,
    /// The runtime throws this.
    Throw(Value),
}

/// `unbox.any T`: the boxed value when the box holds a `T`. A box of another
/// type throws `InvalidCastException`, a null `NullReferenceException`. A
/// value that wasn't boxed here (an unmodeled call's result) passes through.
pub(super) fn unbox_any(insn: &Instruction, emu: &mut Emulator) -> Option<Unboxed> {
    let target = casts::cast_target(insn)?;
    let value = emu.pop();
    let Some(target_ty) = boxed_type(&target) else {
        // A generic `T`: unbox to whatever the box holds.
        emu.push(value.unboxed().clone());
        return Some(Unboxed::Value);
    };
    match value {
        Value::Boxed(b) => match unboxes_as(&b.ty, &target_ty)? {
            true => emu.push(b.value.clone()),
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
        other => emu.push(other),
    }
    Some(Unboxed::Value)
}
