//! Type-level genericization ([`Aggression::Max`]): turn a type definition's
//! fields into type generic parameters (`!0`, `!1`, …), re-instantiated with the
//! original field types everywhere the type is referenced (see [`rewrite`]).
//!
//! First cut (correctness over coverage): only a **sealed reference class** with
//! at least one field, none of whose fields or method signatures mention the
//! type itself (self-references would need the type's own members rewritten to
//! `T<!0,…>`, deferred), and whose fields are all [`scramblable`](super::scramblable).
//! Enums, interfaces, value types, already-generic types and `<Module>` are
//! skipped. The type's own members are left untouched; [`rewrite`](super::rewrite)
//! updates every *other* reference.

use hao::prelude::*;

use super::{scramblable, Aggression};

/// A type that was genericized, and how to refer to the original via its
/// instantiation.
pub struct Genericized {
    /// The now-generic type definition.
    pub type_def: Entry<TypeDef>,
    /// The original field types, in generic-parameter order (`!i` ↔
    /// `true_types[i]`).
    pub true_types: Vec<TypeSig>,
    /// The `TypeSpec` for `type_def<true_types>` — the original type, as a token.
    pub spec: Entry<TypeSpec>,
}

/// Genericizes every eligible type in `module`, returning what was changed (for
/// [`rewrite`](super::rewrite) to fix up references).
pub fn genericize_types(module: &mut Module) -> Vec<Genericized> {
    let types = module.all_types();
    // In-module base types: a type here extends another in-module type. A
    // genericized type must have no in-module subclass (else the subclass's base
    // reference and inherited layout would need rewriting too — deferred).
    let subclassed: Vec<Entry<TypeDef>> = types
        .iter()
        .filter_map(|t| match &t.get().extends {
            Some(TypeDefOrRef::TypeDef(base)) => Some(base.clone()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for ty in &types {
        let Some(true_types) = plan(ty, &subclassed) else {
            continue;
        };
        apply(ty, &true_types);
        let spec = match module
            .import_generic_instance(TypeDefOrRef::TypeDef(ty.clone()), true_types.clone())
        {
            TypeDefOrRef::TypeSpec(spec) => spec,
            _ => unreachable!("import_generic_instance returns a TypeSpec"),
        };
        out.push(Genericized {
            type_def: ty.clone(),
            true_types,
            spec,
        });
    }
    out
}

/// The distinct field types to turn into generic params, or `None` if the type
/// is not an eligible candidate.
fn plan(ty: &Entry<TypeDef>, subclassed: &[Entry<TypeDef>]) -> Option<Vec<TypeSig>> {
    let td = ty.get();
    if td.is_interface() || td.is_enum() || td.is_value_type() {
        return None;
    }
    if !td.generic_params.is_empty() || td.name == "<Module>" {
        return None;
    }
    // Reference class with no in-module subclass (a sealed class trivially
    // qualifies; a plain class qualifies when nothing here extends it), so the
    // instantiation stays closed and no subclass layout needs the generics.
    if subclassed.iter().any(|b| Entry::ptr_eq(b, ty)) {
        return None;
    }
    // No self-referential fields, and every field a scramblable type. Literal
    // (`const`) and HasFieldRVA (initial-data, e.g. array-initializer) fields are
    // skipped: their type carries a constant/laid-out value that cannot become a
    // generic variable, so they keep their concrete type (see [`apply`]).
    let mut order: Vec<TypeSig> = Vec::new();
    for f in &td.fields {
        let fd = f.get();
        if excluded_from_genericize(fd.flags) {
            continue;
        }
        let t = &fd.signature.ty;
        if references(t, ty) || !scramblable(t, Aggression::Max) {
            return None;
        }
        if !order.contains(t) {
            order.push(t.clone());
        }
    }
    if order.is_empty() {
        return None;
    }
    // The type's own methods must not mention the type in their signatures (we
    // leave their bodies/signatures untouched, so a self-reference would dangle).
    for m in &td.methods {
        let sig = &m.get().signature;
        if references(&sig.ret, ty) || sig.params.iter().any(|p| references(p, ty)) {
            return None;
        }
    }
    Some(order)
}

/// Applies the plan: add the generic params, rewrite each field's type to its
/// `!i`, and give the type the ``Name`N`` arity-suffixed name.
fn apply(ty: &Entry<TypeDef>, true_types: &[TypeSig]) {
    let n = true_types.len();
    let mut td = ty.get_mut();
    td.generic_params = (0..n)
        .map(|i| {
            Entry::new(GenericParam {
                number: i as u16,
                flags: Default::default(),
                name: format!("koi{i}"),
                constraints: Vec::new(),
                custom_attributes: Vec::new(),
            })
        })
        .collect();
    for f in &td.fields {
        let mut fd = f.get_mut();
        if excluded_from_genericize(fd.flags) {
            continue;
        }
        if let Some(i) = true_types.iter().position(|x| *x == fd.signature.ty) {
            fd.signature.ty = TypeSig::Var(i as u32);
        }
    }
    td.name = format!("{}`{}", td.name, n);
}

/// Whether a field is excluded from type genericization: a `const` (`Literal`/
/// `HasDefault`) or a field with initial image data (`HasFieldRVA`), whose
/// concrete type cannot be replaced by a generic variable.
fn excluded_from_genericize(flags: FieldFlags) -> bool {
    flags.intersects(FieldFlags::Literal | FieldFlags::HasDefault | FieldFlags::HasFieldRVA)
}

/// Whether `m` is declared on one of the genericized types.
pub(super) fn declared_on_genericized(m: &Entry<Method>, gens: &[Genericized]) -> bool {
    gens.iter().any(|g| {
        g.type_def
            .get()
            .methods
            .iter()
            .any(|gm| Entry::ptr_eq(gm, m))
    })
}

/// Whether `t` mentions the type `ty` (directly or nested).
pub(super) fn references(t: &TypeSig, ty: &Entry<TypeDef>) -> bool {
    match t {
        TypeSig::Class(TypeDefOrRef::TypeDef(td))
        | TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => Entry::ptr_eq(td, ty),
        TypeSig::SzArray(inner) => references(inner, ty),
        TypeSig::Array { element, .. } => references(element, ty),
        TypeSig::GenericInst { generic, args } => {
            references(generic, ty) || args.iter().any(|a| references(a, ty))
        }
        _ => false,
    }
}
