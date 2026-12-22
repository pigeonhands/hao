//! Which static fields a run may read.
//!
//! Every run but a [`Purity::ArgumentsOnly`] one reads them all. An
//! arguments-only run's value may depend on nothing but its arguments, so it
//! reads a static only when the value is the same at every call:
//!
//! - a `const` (`literal`) field, always;
//! - a static of a type the run itself is initializing, for the initializer
//!   to work with;
//! - any other, when the caller says so through
//!   [`VmOptions::invariant_statics`](super::VmOptions::invariant_statics),
//!   which then answers for every one of them;
//! - with no one to ask, an `initonly` field whose type is immutable data
//!   and whose type initializer wasn't abandoned. `initonly` fixes the slot,
//!   not what an array or object in it holds.
//!
//! A read through a static's address ([`Value::StaticRef`]) is a read of the
//! static, wherever the address came from.

use hao::dotnet::entries::{TypeDef, TypeDefOrRef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::SystemType;
use hao::prelude::FieldFlags;

use super::{RunCtx, StaticField};
use crate::purity::{Impurity, Purity};
use crate::value::Value;

/// How deep a struct's fields are followed before its type is taken to be
/// able to hold a reference.
const STRUCT_NESTING_LIMIT: usize = 8;

/// The value of static `field`, or `None` when the run may not read it (the
/// refusal is recorded).
pub(super) fn read(field: &StaticField, run: &mut RunCtx<'_, '_>) -> Option<Value> {
    may_read(field, run).then(|| run.statics.get_field(field))
}

/// Whether the run may read static `field` (see the [module docs](self)).
/// A refusal is recorded as the run's impurity.
pub(super) fn may_read(field: &StaticField, run: &mut RunCtx<'_, '_>) -> bool {
    if let Some(used) = run.report.statics.as_mut() {
        used.record_read(field);
    }
    match run.opts.purity {
        Purity::Permissive | Purity::Strict => return true,
        Purity::ArgumentsOnly => {}
    }
    let flags = field.field.get().flags;
    let readable = flags.contains(FieldFlags::Literal)
        || crate::provenance::initializing_owner_of(&field.field)
        || match run.opts.invariant_statics {
            Some(vouch) => vouch(field),
            None => flags.contains(FieldFlags::InitOnly) && fixed_once_initialized(field, run),
        };
    if !readable {
        run.report.impurity.get_or_insert_with(|| {
            let name = MemberToken::Field(field.field.clone()).display_name();
            Box::new(Impurity::StaticRead(name))
        });
    }
    readable
}

/// Whether an `initonly` `field` holds the same value at every call: its
/// type is immutable data, and its declaring type's initializer wasn't
/// abandoned part-way with the field half set up.
fn fixed_once_initialized(field: &StaticField, run: &RunCtx<'_, '_>) -> bool {
    let definition = field.field.get();
    let abandoned = definition
        .declaring_type
        .upgrade()
        .is_some_and(|owner| run.statics.initializer_failed_in(&owner, &field.type_args));
    if abandoned {
        return false;
    }
    let declared = &definition.signature.ty;
    if declared.is_open() {
        is_immutable_data(&declared.instantiate(&field.type_args, &[]), 0)
    } else {
        is_immutable_data(declared, 0)
    }
}

/// Whether a value of type `ty` is the whole of what a slot of that type
/// holds, so nothing can change behind the slot: a number, `bool`, `char`,
/// string, enum, or a struct made of those.
fn is_immutable_data(ty: &TypeSig, nesting: usize) -> bool {
    match ty {
        TypeSig::Primitive(primitive) => is_immutable_primitive(*primitive),
        TypeSig::ValueType(ty) => is_immutable_struct(ty, nesting),
        TypeSig::Modified { ty, .. } => is_immutable_data(ty, nesting),
        // A reference to something that can be written, or a type known only
        // once instantiated.
        TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::Pinned(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::GenericInst { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_)
        | TypeSig::FnPtr(_) => false,
    }
}

fn is_immutable_primitive(primitive: PrimitiveType) -> bool {
    use PrimitiveType as P;
    match primitive {
        P::Boolean
        | P::Char
        | P::I1
        | P::U1
        | P::I2
        | P::U2
        | P::I4
        | P::U4
        | P::I8
        | P::U8
        | P::R4
        | P::R8
        | P::I
        | P::U
        | P::String => true,
        P::Void | P::Object | P::TypedByRef => false,
    }
}

/// The BCL structs that hold no reference.
const IMMUTABLE_SYSTEM_STRUCTS: [SystemType; 6] = [
    SystemType::Decimal,
    SystemType::DateTime,
    SystemType::TimeSpan,
    SystemType::Guid,
    SystemType::IntPtr,
    SystemType::UIntPtr,
];

fn is_immutable_struct(ty: &TypeDefOrRef, nesting: usize) -> bool {
    if IMMUTABLE_SYSTEM_STRUCTS
        .iter()
        .any(|system_type| ty.is_system_type(*system_type))
    {
        return true;
    }
    if nesting >= STRUCT_NESTING_LIMIT {
        return false;
    }
    // A struct whose definition isn't at hand may hold anything.
    let TypeDefOrRef::TypeDef(definition) = ty else {
        return false;
    };
    let definition = definition.get();
    is_enum(&definition)
        || definition.fields.iter().all(|field| {
            let field = field.get();
            field.is_static() || is_immutable_data(&field.signature.ty, nesting + 1)
        })
}

fn is_enum(definition: &TypeDef) -> bool {
    definition
        .extends
        .as_ref()
        .is_some_and(|base| base.is_system_type(SystemType::Enum))
}
