//! Resolving a member reference to the in-module definition it names, by
//! name *and* full signature: `Add(int)` and `Add(long)` are different
//! overloads, and a field is matched by its type as well as its name.
//!
//! A reference to a member of a generic type (`Box<int>::Get`) carries the
//! definition's own signature, written in terms of the type's parameters
//! (`!0 Get()`), so signatures compare structurally: a class or value type by
//! the definition it names, a generic parameter by its position.

use hao::dotnet::entries::{Entry, Field, MemberRef, MemberRefParent, Method, TypeDef};
use hao::dotnet::entries::{TypeDefOrRef, TypeSpec};
use hao::dotnet::signature::{MemberRefSig, MethodSig, SignatureFlags, TypeSig};

/// The in-module type a member reference's parent names: the type itself,
/// or the generic definition of an instantiation of it (`Box`1<int>`). A
/// type of another assembly isn't one.
pub(crate) fn member_ref_owner(parent: &MemberRefParent) -> Option<Entry<TypeDef>> {
    match parent {
        MemberRefParent::TypeDef(t) => Some(t.clone()),
        MemberRefParent::TypeSpec(spec) => match spec.get().signature.type_def_or_ref()? {
            TypeDefOrRef::TypeDef(t) => Some(t.clone()),
            TypeDefOrRef::TypeRef(_) | TypeDefOrRef::TypeSpec(_) => None,
        },
        MemberRefParent::TypeRef(_)
        | MemberRefParent::ModuleRef(_)
        | MemberRefParent::Method(_) => None,
    }
}

/// The method definition a method reference names: the method of an
/// in-module type with the reference's name and signature, or the method a
/// vararg call site refers to.
pub(crate) fn resolve_method_ref(reference: &Entry<MemberRef>) -> Option<Entry<Method>> {
    let reference = reference.get();
    let MemberRefSig::Method(signature) = &reference.signature else {
        return None;
    };
    if let MemberRefParent::Method(method) = &reference.parent {
        return Some(method.clone());
    }
    let owner = member_ref_owner(&reference.parent)?;
    let owner = owner.get();
    owner
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            m.name == reference.name && same_method_sig(&m.signature, signature)
        })
        .cloned()
}

/// The field definition a field reference names: the field of an in-module
/// type with the reference's name and type.
pub(crate) fn resolve_field_ref(reference: &Entry<MemberRef>) -> Option<Entry<Field>> {
    let reference = reference.get();
    let MemberRefSig::Field(signature) = &reference.signature else {
        return None;
    };
    let owner = member_ref_owner(&reference.parent)?;
    let owner = owner.get();
    owner
        .fields
        .iter()
        .find(|f| {
            let f = f.get();
            f.name == reference.name && same_type_sig(&f.signature.ty, &signature.ty)
        })
        .cloned()
}

/// Whether two method signatures are the same: instance or static, generic
/// arity, return and parameter types. A vararg call site's extra arguments
/// aren't part of the method's signature.
pub(crate) fn same_method_sig(a: &MethodSig, b: &MethodSig) -> bool {
    let shape = SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS | SignatureFlags::GENERIC;
    (a.flags & shape) == (b.flags & shape)
        && a.generic_param_count == b.generic_param_count
        && a.params.len() == b.params.len()
        && same_type_sig(&a.ret, &b.ret)
        && a.params
            .iter()
            .zip(&b.params)
            .all(|(x, y)| same_type_sig(x, y))
}

/// Whether two signatures name the same type.
pub(crate) fn same_type_sig(a: &TypeSig, b: &TypeSig) -> bool {
    use TypeSig as T;
    let (a, b) = (as_primitive(a), as_primitive(b));
    match (&*a, &*b) {
        (T::Primitive(x), T::Primitive(y)) => x == y,
        (T::ValueType(x), T::ValueType(y)) | (T::Class(x), T::Class(y)) => same_type(x, y),
        (T::Ptr(x), T::Ptr(y))
        | (T::ByRef(x), T::ByRef(y))
        | (T::Pinned(x), T::Pinned(y))
        | (T::SzArray(x), T::SzArray(y)) => same_type_sig(x, y),
        (
            T::Array {
                element: x,
                shape: sx,
            },
            T::Array {
                element: y,
                shape: sy,
            },
        ) => sx == sy && same_type_sig(x, y),
        (
            T::GenericInst {
                generic: gx,
                args: ax,
            },
            T::GenericInst {
                generic: gy,
                args: ay,
            },
        ) => {
            ax.len() == ay.len()
                && same_type_sig(gx, gy)
                && ax.iter().zip(ay).all(|(x, y)| same_type_sig(x, y))
        }
        (T::Var(x), T::Var(y)) | (T::MVar(x), T::MVar(y)) => x == y,
        (T::FnPtr(x), T::FnPtr(y)) => {
            x.calling_convention == y.calling_convention && same_method_sig(x, y)
        }
        (
            T::Modified {
                required: rx,
                modifier: mx,
                ty: tx,
            },
            T::Modified {
                required: ry,
                modifier: my,
                ty: ty_,
            },
        ) => rx == ry && same_type(mx, my) && same_type_sig(tx, ty_),
        // Signatures of different shapes name different types.
        _ => false,
    }
}

/// A class or value type naming a primitive (`valuetype System.Int32`) as
/// the primitive itself, so it matches the element-type encoding.
fn as_primitive(ty: &TypeSig) -> std::borrow::Cow<'_, TypeSig> {
    match ty {
        TypeSig::ValueType(named @ TypeDefOrRef::TypeRef(_))
        | TypeSig::Class(named @ TypeDefOrRef::TypeRef(_)) => match crate::value::elem_sig(named) {
            Some(primitive @ TypeSig::Primitive(_)) => std::borrow::Cow::Owned(primitive),
            _ => std::borrow::Cow::Borrowed(ty),
        },
        other => std::borrow::Cow::Borrowed(other),
    }
}

/// Whether two type tokens name the same type: the same definition when both
/// resolve, the same full name otherwise; a type spec by its signature.
pub(crate) fn same_type(a: &TypeDefOrRef, b: &TypeDefOrRef) -> bool {
    match (a, b) {
        (TypeDefOrRef::TypeSpec(x), TypeDefOrRef::TypeSpec(y)) => same_spec(x, y),
        (TypeDefOrRef::TypeSpec(_), _) | (_, TypeDefOrRef::TypeSpec(_)) => false,
        _ => match (a.resolve(), b.resolve()) {
            (Some(x), Some(y)) => x == y,
            _ => a.full_name() == b.full_name(),
        },
    }
}

fn same_spec(a: &Entry<TypeSpec>, b: &Entry<TypeSpec>) -> bool {
    a.ptr_eq(b) || same_type_sig(&a.get().signature, &b.get().signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn overloads_resolve_by_signature_and_fields_by_type() {
        let mut module = Module::new("Res", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Res", "Holder").unwrap();
        let add_int = holder.add_method(Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        ));
        let add_long = holder.add_method(Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64]),
        ));
        let reference = |sig: MethodSig| {
            Entry::new(MemberRef {
                parent: MemberRefParent::TypeDef(holder.clone()),
                name: "Add".into(),
                signature: MemberRefSig::Method(sig),
                custom_attributes: Vec::new(),
            })
        };
        let long_ref = reference(MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64]));
        let int_ref = reference(MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]));
        assert_eq!(resolve_method_ref(&long_ref), Some(add_long));
        assert_eq!(resolve_method_ref(&int_ref), Some(add_int));
        let none = reference(MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]));
        assert_eq!(resolve_method_ref(&none), None);

        // IL allows two fields of one name with different types.
        let field = |ty: TypeSig| {
            Field::new(
                FieldFlags::Public | FieldFlags::Static,
                "F",
                FieldSig { ty },
            )
        };
        let int_field = holder.add_field(field(TypeSig::INT32));
        let string_field = holder.add_field(field(TypeSig::STRING));
        let field_ref = |ty: TypeSig| {
            Entry::new(MemberRef {
                parent: MemberRefParent::TypeDef(holder.clone()),
                name: "F".into(),
                signature: MemberRefSig::Field(FieldSig { ty }),
                custom_attributes: Vec::new(),
            })
        };
        assert_eq!(
            resolve_field_ref(&field_ref(TypeSig::STRING)),
            Some(string_field)
        );
        assert_eq!(
            resolve_field_ref(&field_ref(TypeSig::INT32)),
            Some(int_field)
        );
    }
}
