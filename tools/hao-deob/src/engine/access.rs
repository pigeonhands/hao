//! Member accessibility and external visibility, as the runtime checks them.
//!
//! A rewrite that moves a reference from one method into another (redirecting
//! a caller past a forwarder to the forwarder's target) is only valid if the
//! new referencing type may access the target: a `private` method reached
//! through a `public` forwarder throws `MethodAccessException` when called
//! directly from another type. And a rewrite that deletes a member, or folds
//! what a field holds, is only valid if no other assembly can reach it.

use hao::dotnet::entries::{Entry, Field, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use hao::dotnet::signature::MemberRefSig;

/// A member's declared accessibility (the shared encoding of a method's
/// `MemberAccessMask` and a field's `FieldAccessMask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberAccess {
    CompilerControlled,
    Private,
    FamilyAndAssembly,
    Assembly,
    Family,
    FamilyOrAssembly,
    Public,
}

impl MemberAccess {
    fn from_bits(bits: u16) -> Self {
        match bits & 0x7 {
            0 => MemberAccess::CompilerControlled,
            1 => MemberAccess::Private,
            2 => MemberAccess::FamilyAndAssembly,
            3 => MemberAccess::Assembly,
            4 => MemberAccess::Family,
            5 => MemberAccess::FamilyOrAssembly,
            _ => MemberAccess::Public,
        }
    }

    fn of_method(method: &Method) -> Self {
        Self::from_bits((method.flags & MethodFlags::MemberAccessMask).bits())
    }

    fn of_field(field: &Field) -> Self {
        Self::from_bits((field.flags & FieldFlags::FieldAccessMask).bits())
    }

    /// Whether another assembly can reach a member with this access (on a
    /// type it can see): `public`, `protected` and `protected internal`.
    fn is_external(self) -> bool {
        match self {
            MemberAccess::Public | MemberAccess::Family | MemberAccess::FamilyOrAssembly => true,
            MemberAccess::CompilerControlled
            | MemberAccess::Private
            | MemberAccess::FamilyAndAssembly
            | MemberAccess::Assembly => false,
        }
    }
}

/// Whether another assembly can name `ty`: it is `public`, or nested `public`,
/// `protected` or `protected internal` in a type that is itself externally
/// visible.
pub fn type_externally_visible(ty: &Entry<TypeDef>) -> bool {
    let td = ty.get();
    let visibility = td.flags & TypeAttributes::VisibilityMask;
    let own = visibility == TypeAttributes::Public
        || visibility == TypeAttributes::NestedPublic
        || visibility == TypeAttributes::NestedFamily
        || visibility == TypeAttributes::NestedFamORAssem;
    own && td
        .declaring_type
        .upgrade()
        .is_none_or(|outer| type_externally_visible(&outer))
}

/// Whether another assembly can reach `method`: its access lets it, on a type
/// it can see.
pub fn method_externally_visible(method: &Entry<Method>) -> bool {
    let md = method.get();
    MemberAccess::of_method(&md).is_external()
        && md
            .declaring_type
            .upgrade()
            .is_none_or(|owner| type_externally_visible(&owner))
}

/// Whether another assembly can reach `field`: its access lets it, on a type
/// it can see.
pub fn field_externally_visible(field: &Entry<Field>) -> bool {
    let fd = field.get();
    MemberAccess::of_field(&fd).is_external()
        && fd
            .declaring_type
            .upgrade()
            .is_none_or(|owner| type_externally_visible(&owner))
}

/// Whether code in `from` may reference `target` (a method or field token).
///
/// An in-module member is checked against its access and its declaring type's
/// nesting. A member of another assembly (a `MemberRef` on a type reference)
/// is assumed accessible: only its public surface can be referenced from
/// outside it, short of `protected` members of a base type, which the caller
/// of this check never introduces. A `MemberRef` on an in-module type is
/// accessible only if every same-named member of that type is.
pub fn accessible_from(target: &MemberToken, from: &Entry<TypeDef>) -> bool {
    match target {
        MemberToken::Method(method) => method_accessible_from(method, from),
        MemberToken::Field(field) => field_accessible_from(field, from),
        MemberToken::MethodSpec(spec) => {
            let method = spec.get().method.clone();
            match method {
                hao::dotnet::entries::MethodDefOrRef::Method(m) => method_accessible_from(&m, from),
                hao::dotnet::entries::MethodDefOrRef::MemberRef(r) => {
                    accessible_from(&MemberToken::MemberRef(r), from)
                }
            }
        }
        MemberToken::MemberRef(reference) => {
            let reference = reference.get();
            let Some(owner) = reference.parent.as_type().and_then(|t| in_module_type(&t)) else {
                return true; // a member of another assembly
            };
            let owner_def = owner.get();
            match &reference.signature {
                MemberRefSig::Method(_) => owner_def
                    .methods
                    .iter()
                    .filter(|m| m.get().name == reference.name)
                    .all(|m| method_accessible_from(m, from)),
                MemberRefSig::Field(_) => owner_def
                    .fields
                    .iter()
                    .filter(|f| f.get().name == reference.name)
                    .all(|f| field_accessible_from(f, from)),
            }
        }
        // Types and other tokens are not redirected targets.
        _ => false,
    }
}

fn method_accessible_from(method: &Entry<Method>, from: &Entry<TypeDef>) -> bool {
    let md = method.get();
    let access = MemberAccess::of_method(&md);
    match md.declaring_type.upgrade() {
        Some(owner) => member_accessible_from(access, &owner, from),
        None => false,
    }
}

fn field_accessible_from(field: &Entry<Field>, from: &Entry<TypeDef>) -> bool {
    let fd = field.get();
    let access = MemberAccess::of_field(&fd);
    match fd.declaring_type.upgrade() {
        Some(owner) => member_accessible_from(access, &owner, from),
        None => false,
    }
}

/// Whether a member of `owner` with `access` may be referenced from `from`
/// (both in this assembly).
fn member_accessible_from(
    access: MemberAccess,
    owner: &Entry<TypeDef>,
    from: &Entry<TypeDef>,
) -> bool {
    if !type_accessible_from(owner, from) {
        return false;
    }
    match access {
        MemberAccess::Public | MemberAccess::Assembly | MemberAccess::FamilyOrAssembly => true,
        MemberAccess::Private | MemberAccess::CompilerControlled => is_within(from, owner),
        MemberAccess::Family | MemberAccess::FamilyAndAssembly => {
            is_within(from, owner) || derives_from(from, owner)
        }
    }
}

/// Whether `ty` may be named from `from` (both in this assembly): a top-level
/// type always; a nested one when its enclosing type may be and its own
/// nested visibility lets `from` in.
fn type_accessible_from(ty: &Entry<TypeDef>, from: &Entry<TypeDef>) -> bool {
    let td = ty.get();
    let Some(outer) = td.declaring_type.upgrade() else {
        return true;
    };
    if !type_accessible_from(&outer, from) {
        return false;
    }
    let visibility = td.flags & TypeAttributes::VisibilityMask;
    if visibility == TypeAttributes::NestedPublic
        || visibility == TypeAttributes::NestedAssembly
        || visibility == TypeAttributes::NestedFamORAssem
    {
        true
    } else if visibility == TypeAttributes::NestedFamily
        || visibility == TypeAttributes::NestedFamANDAssem
    {
        is_within(from, &outer) || derives_from(from, &outer)
    } else {
        // NestedPrivate (and a top-level visibility on a nested type).
        is_within(from, &outer)
    }
}

/// Whether `inner` is `outer` or nested (at any depth) inside it.
fn is_within(inner: &Entry<TypeDef>, outer: &Entry<TypeDef>) -> bool {
    let mut current = Some(inner.clone());
    while let Some(ty) = current {
        if ty == *outer {
            return true;
        }
        current = ty.get().declaring_type.upgrade();
    }
    false
}

/// Whether `ty`, or a type it is nested in, derives from `base` through
/// in-module base types.
fn derives_from(ty: &Entry<TypeDef>, base: &Entry<TypeDef>) -> bool {
    let mut enclosing = Some(ty.clone());
    while let Some(candidate) = enclosing {
        let mut current = candidate.get().extends.as_ref().and_then(in_module_type);
        // Bounded by the number of types: a malformed cycle can't spin forever.
        for _ in 0..4096 {
            let Some(parent) = current else {
                break;
            };
            if parent == *base {
                return true;
            }
            current = parent.get().extends.as_ref().and_then(in_module_type);
        }
        enclosing = candidate.get().declaring_type.upgrade();
    }
    false
}

/// The in-module type definition a type reference names (through a generic
/// instantiation), if it is one.
fn in_module_type(ty: &TypeDefOrRef) -> Option<Entry<TypeDef>> {
    match ty {
        TypeDefOrRef::TypeDef(t) => Some(t.clone()),
        TypeDefOrRef::TypeSpec(spec) => in_module_type(spec.get().signature.type_def_or_ref()?),
        TypeDefOrRef::TypeRef(_) => None,
    }
}
