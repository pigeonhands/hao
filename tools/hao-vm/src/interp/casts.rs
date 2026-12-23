//! `castclass` and `isinst`: whether a value is an instance of a type.
//!
//! The answer comes from what the VM knows of the value's type: a string is a
//! `System.String`, an in-module object has its `TypeDef` (walked through its
//! base types and interfaces), an array its element type. `box` keeps a scalar
//! as it is, so a boxed scalar's exact type is known only as far as its value
//! kind tells (`I64` is a `long`). Where the type can't be pinned down, the
//! test answers `None`.

use hao::dotnet::entries::{Entry, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, Operand};
use hao::prelude::well_known::{SystemType, TypeName, WellKnown};
use hao::prelude::TypeAttributes;

use super::{boxing, Step};
use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::value::{BoxedType, FloatWidth, Value};

/// The type a `castclass`/`isinst` names.
pub(super) fn cast_target(insn: &Instruction) -> Option<TypeDefOrRef> {
    match &insn.operand {
        Operand::Token(token) => token.as_type(),
        _ => None,
    }
}

/// Whether `value` is an instance of `target`; `None` where that isn't known.
/// `null` and `Unknown` are the callers' to handle.
pub(crate) fn instance_of(value: &Value, target: &TypeDefOrRef) -> Option<bool> {
    if target.is_system_type(SystemType::Object) {
        return match value {
            Value::Str(_)
            | Value::Array(_)
            | Value::Object(_)
            | Value::Native(_)
            | Value::Boxed(_)
            | Value::Encoding(_)
            | Value::Bcl(_)
            | Value::Type(_)
            | Value::I32(_)
            | Value::I64(_)
            | Value::F64(..) => Some(true),
            // Not object references, or not known.
            Value::Unknown
            | Value::Null
            | Value::ElemRef(..)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::TypedRef(_)
            | Value::StaticRef(_) => None,
        };
    }
    match value {
        Value::Str(_) => {
            if target.is_system_type(SystemType::String) {
                Some(true)
            } else if matches!(target, TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeSpec(_))
                || target.resolve().is_some()
                || target.is_system_type(SystemType::Array)
                || matches!(boxing::boxed_type(target), Some(BoxedType::Primitive(_)))
            {
                // `string` is sealed: not an array, not a primitive, and
                // implementing no in-module interface.
                Some(false)
            } else {
                // A BCL interface `string` may implement.
                None
            }
        }
        Value::Object(object) => {
            let ty = object.borrow().ty.clone();
            derives_from(&ty, target)
        }
        Value::Array(array) => {
            if target.is_system_type(SystemType::Array) {
                return Some(true);
            }
            if target.is_system_type(SystemType::String) {
                return Some(false);
            }
            let TypeDefOrRef::TypeSpec(spec) = target else {
                // Some other class or interface: arrays implement BCL
                // interfaces (`IList<T>`, …) but no in-module type.
                return target.resolve().map(|_| false);
            };
            let hao::dotnet::signature::TypeSig::SzArray(want) = &spec.get().signature else {
                return None;
            };
            // Equal element types match; reference arrays are covariant, so a
            // different element type isn't a definite no.
            let have = array.borrow().elem.clone()?;
            (have == **want).then_some(true)
        }
        // A boxed in-module struct is an instance of whatever the struct is.
        Value::Boxed(b) if matches!(b.value, Value::Object(_)) => instance_of(&b.value, target),
        Value::Boxed(b) => boxed_instance_of(&b.ty, target),
        Value::Native(_) => {
            if let Some(delegate) = super::delegates::delegate_of(value) {
                return delegate_instance_of(&delegate, target);
            }
            let exception = exceptions::exception_of(value)?;
            exceptions::exception_instance_of(exception.ty, target)
        }
        // A `Type` is a `MemberInfo`; it implements BCL interfaces only, never
        // an in-module type.
        Value::Type(_) => {
            if target.is_system_type(SystemType::Type)
                || target.well_known()
                    == Some(WellKnown::SystemReflection(
                        hao::prelude::well_known::SystemReflectionType::MemberInfo,
                    ))
            {
                Some(true)
            } else if target.resolve().is_some() || target.is_system_type(SystemType::String) {
                Some(false)
            } else {
                None
            }
        }
        Value::I32(_) | Value::I64(_) | Value::F64(..) => {
            if target.is_system_type(SystemType::ValueType) {
                Some(true)
            } else {
                primitive(value, target)
            }
        }
        _ => None,
    }
}

/// [`instance_of`], with an object's answer remembered per type: an object
/// of the same type is an instance of the same types.
pub(super) fn instance_of_memoized(
    value: &Value,
    target: &TypeDefOrRef,
    caches: &mut super::RunCaches,
) -> Option<bool> {
    match value {
        Value::Object(object) => {
            let ty = object.borrow().ty.clone();
            caches.derives_from(ty, target, |ty| {
                if target.is_system_type(SystemType::Object) {
                    Some(true)
                } else {
                    derives_from(ty, target)
                }
            })
        }
        value => instance_of(value, target),
    }
}

/// `castclass T`: the value itself when it is a `T` (or null). An
/// unknown value stays unknown, as an unmodeled call's result is taken
/// not to throw; a value known not to be a `T` (InvalidCastException)
/// or one whose type can't be told bails.
pub(super) fn cast_class(
    insn: &Instruction,
    emu: &mut Emulator,
    caches: &mut super::RunCaches,
) -> Option<Step> {
    let value = emu.pop();
    if !matches!(value, Value::Null | Value::Unknown) {
        let target = cast_target(insn)?;
        match instance_of_memoized(&value, &target, caches) {
            Some(true) => {}
            Some(false) => {
                return Some(Step::Throw(exceptions::runtime(
                    SystemType::InvalidCastException,
                )))
            }
            None => return None,
        }
    }
    emu.push(value);
    Some(Step::Advance)
}

/// `isinst T`: the value when it is a `T`, else null. A bare scalar
/// standing for a boxed one (an unmodeled call's `object` result)
/// that is a `T` is boxed as the `T` it was found to be, so it is a
/// non-null reference (its own value may be 0, and the result usually
/// feeds a `brtrue`) that still unboxes to its value. Matched by
/// `object` or `ValueType` alone, its exact type isn't known.
pub(super) fn is_instance(
    insn: &Instruction,
    emu: &mut Emulator,
    caches: &mut super::RunCaches,
) -> Option<Step> {
    let value = emu.pop();
    let target = cast_target(insn)?;
    let result = match value {
        Value::Null => Value::Null,
        Value::Unknown => Value::Unknown,
        _ => match instance_of_memoized(&value, &target, caches) {
            Some(true) => match value {
                Value::I32(_) | Value::I64(_) | Value::F64(..) => {
                    match boxing::boxed_type(&target) {
                        Some(ty @ crate::value::BoxedType::Primitive(_)) => Value::boxed(ty, value),
                        _ => Value::Unknown,
                    }
                }
                _ => value,
            },
            Some(false) => Value::Null,
            None => Value::Unknown,
        },
    };
    emu.push(result);
    Some(Step::Advance)
}

/// `sizeof T`: a primitive's size (`T` resolved through the frame's
/// instantiation). A struct's layout isn't modeled: unknown.
pub(super) fn size_of(insn: &Instruction, emu: &mut Emulator) -> Option<Step> {
    use hao::dotnet::signature::{PrimitiveType, TypeSig};
    let size = cast_target(insn)
        .and_then(|ty| match TypeSig::of_type(&ty) {
            // Native integers and pointers are 64-bit.
            TypeSig::Primitive(PrimitiveType::I | PrimitiveType::U) | TypeSig::Ptr(_) => Some(8),
            TypeSig::Primitive(p) => p.size(),
            TypeSig::ValueType(_)
            | TypeSig::Class(_)
            | TypeSig::GenericInst { .. }
            | TypeSig::SzArray(_)
            | TypeSig::Array { .. }
            | TypeSig::ByRef(_)
            | TypeSig::FnPtr(_)
            | TypeSig::Pinned(_)
            | TypeSig::Modified { .. }
            | TypeSig::Var(_)
            | TypeSig::MVar(_) => None,
        })
        .map_or(Value::Unknown, |n| Value::I32(n as i32));
    emu.push(size);
    Some(Step::Advance)
}

/// Whether `ty` is `target` or derives from or implements it.
fn derives_from(ty: &Entry<TypeDef>, target: &TypeDefOrRef) -> Option<bool> {
    let wanted = target.resolve();
    let same = |candidate: &TypeDefOrRef| match (&wanted, candidate.resolve()) {
        (Some(want), Some(have)) => want == &have,
        // A BCL type in the chain: compare by name.
        _ => candidate.full_name() == target.full_name(),
    };
    let mut unresolved = false;
    let mut interfaces: Vec<TypeDefOrRef> = Vec::new();
    for def in crate::hierarchy::with_bases(ty) {
        if wanted.as_ref() == Some(&def) {
            return Some(true);
        }
        let def = def.get();
        interfaces.extend(def.interfaces.iter().map(|i| i.interface.clone()));
        match &def.extends {
            Some(base) if same(base) => return Some(true),
            Some(base) => {
                // A generic base written with the type's own parameters
                // (`class D<T> : B<T>`) can't be compared by name with a
                // target instance (`B<int>`), so a miss decides nothing.
                if let TypeDefOrRef::TypeSpec(spec) = base {
                    if spec.get().signature.is_open() {
                        unresolved = true;
                    }
                }
                let in_module = base.resolve_definition().is_some();
                if !in_module && !base.is_system_type(SystemType::Object) {
                    match bcl_exception(base) {
                        // A BCL exception base: its ancestors are known.
                        Some(ty) => match exceptions::exception_instance_of(ty, target) {
                            Some(true) => return Some(true),
                            Some(false) => {}
                            None => unresolved = true,
                        },
                        // Another BCL base has ancestors not visible here.
                        None => unresolved = true,
                    }
                }
            }
            None => {}
        }
    }
    // Interfaces, including the ones they extend, each in-module one once.
    let mut extended: Vec<Entry<TypeDef>> = Vec::new();
    let mut seen = 0;
    while seen < interfaces.len() {
        let interface = interfaces[seen].clone();
        seen += 1;
        if same(&interface) {
            return Some(true);
        }
        match interface.resolve() {
            Some(def) if extended.contains(&def) => {}
            Some(def) => {
                interfaces.extend(def.get().interfaces.iter().map(|i| i.interface.clone()));
                extended.push(def);
            }
            None => unresolved = true,
        }
    }
    (!unresolved).then_some(false)
}

/// A box of `ty` against `target`: `System.Object` and `System.ValueType`
/// hold any box, `System.Enum` an enum's; another value type is matched
/// exactly. A reference type is never one, and an interface (`IComparable`,
/// …) depends on the boxed type's interfaces, not visible here.
fn boxed_instance_of(ty: &BoxedType, target: &TypeDefOrRef) -> Option<bool> {
    if target.is_system_type(SystemType::Object) || target.is_system_type(SystemType::ValueType) {
        return Some(true);
    }
    if target.is_system_type(SystemType::Enum) {
        return match ty {
            BoxedType::Primitive(_) => Some(false),
            BoxedType::ValueType(t) => t.resolve().map(|def| {
                def.get()
                    .extends
                    .as_ref()
                    .is_some_and(|base| base.is_system_type(SystemType::Enum))
            }),
        };
    }
    if let Some(def) = target.resolve() {
        if def.get().flags.contains(TypeAttributes::Interface) {
            return None;
        }
    }
    match boxing::boxed_type(target) {
        // `string`, `object` and generic targets.
        None if target.is_system_type(SystemType::String) => Some(false),
        None => None,
        Some(BoxedType::ValueType(t)) if t.resolve().is_none() && !is_value_type_name(&t) => None,
        Some(want) => boxing::is_exactly(ty, &want),
    }
}

/// Whether a type of another assembly is known to be a value type: one the
/// catalog marks as such. A boxed value may be an instance of another BCL
/// type it doesn't know, such as an interface the value type implements.
fn is_value_type_name(ty: &TypeDefOrRef) -> bool {
    ty.well_known().is_some_and(|known| known.is_value_type())
}

/// The BCL exception type `ty` names, if it names one.
fn bcl_exception(ty: &TypeDefOrRef) -> Option<WellKnown> {
    ty.well_known()
        .filter(|&known| exceptions::is_exception(known))
}

/// A boxed scalar against a primitive type: `Some(true)` when the value's kind
/// is that type, `Some(false)` when it is a different number type. On the
/// stack a `char` or `bool` is also an `I32`, so this answers as the VM's own
/// interpreter needs for its `isinst int64`/`double` dispatch.
fn primitive(value: &Value, target: &TypeDefOrRef) -> Option<bool> {
    let TypeDefOrRef::TypeRef(r) = target else {
        return None;
    };
    let WellKnown::System(st) = r.get().well_known()? else {
        return None;
    };
    match (st, value) {
        (SystemType::Int64, Value::I64(_)) => Some(true),
        (SystemType::Int32, Value::I32(_)) => Some(true),
        (SystemType::Double, Value::F64(_, FloatWidth::R8)) => Some(true),
        (SystemType::Single, Value::F64(_, FloatWidth::R4)) => Some(true),
        (
            SystemType::Int64 | SystemType::Int32 | SystemType::Double | SystemType::Single,
            Value::I32(_) | Value::I64(_) | Value::F64(..),
        ) => Some(false),
        _ => None,
    }
}

/// Whether a delegate is an instance of `target`: its own delegate type,
/// `MulticastDelegate`, `Delegate` or `object`; never another in-module type.
fn delegate_instance_of(
    delegate: &super::delegates::Delegate,
    target: &TypeDefOrRef,
) -> Option<bool> {
    if target.is_system_type(SystemType::Object)
        || target.is_system_type(SystemType::Delegate)
        || target.is_system_type(SystemType::MulticastDelegate)
    {
        return Some(true);
    }
    let own = crate::RuntimeType::of_token(delegate.delegate_type.as_ref()?)?;
    let wanted = crate::RuntimeType::of_token(target)?;
    if own == wanted {
        return Some(true);
    }
    // A delegate type is sealed: anything else in this module isn't one of
    // its bases. A BCL interface (`ICloneable`) may be.
    target.resolve().is_some().then_some(false)
}
