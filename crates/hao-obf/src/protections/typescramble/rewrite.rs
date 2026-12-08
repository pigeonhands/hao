//! Module-wide reference rewriting for type-level genericization: after
//! [`types::genericize_types`](super::types) makes a type `T` generic, every
//! *other* reference to `T` must become the instantiation `T<original types>`.
//!
//! - **signatures** (fields, method params/returns, body locals): a `TypeSig`
//!   mentioning `T` becomes `GenericInst { T, true_types }` (recursively).
//! - **body tokens**: a field/method token on `T` becomes a `MemberRef` whose
//!   parent is the `T<…>` `TypeSpec`; a type token (`ldtoken`/`castclass`/…) for
//!   `T` becomes the `TypeSpec`.
//!
//! The genericized types' own members are left untouched (their self-references
//! would need `T<!0,…>`, which the eligibility gate in [`types`](super::types)
//! rules out).

use hao::dotnet::entries::{MemberRef, MemberRefParent};
use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::MemberRefSig;
use hao::prelude::*;

use super::types::Genericized;

/// Rewrites every reference to a genericized type across `module`.
pub fn rewrite_module(module: &mut Module, gens: &[Genericized]) {
    let types = module.all_types();
    for ty in &types {
        if gens.iter().any(|g| Entry::ptr_eq(&g.type_def, ty)) {
            continue; // a genericized type's own members stay as-is
        }
        // Snapshot members so we don't hold `ty`'s borrow while mutating module.
        let (fields, methods) = {
            let td = ty.get();
            (td.fields.clone(), td.methods.clone())
        };
        for f in &fields {
            rewrite_sig(&mut f.get_mut().signature.ty, gens);
        }
        for m in &methods {
            let mut md = m.get_mut();
            rewrite_sig(&mut md.signature.ret, gens);
            for p in md.signature.params.iter_mut() {
                rewrite_sig(p, gens);
            }
            if let Some(body) = md.body.as_mut() {
                for l in body.locals.iter_mut() {
                    rewrite_sig(l, gens);
                }
                for instr in body.instructions.iter_mut() {
                    rewrite_token(&mut instr.operand, gens, module);
                }
            }
        }
    }
}

/// Rewrites a `TypeSig` in place: any mention of a genericized type `T` becomes
/// `T<true_types>`. Recurses through arrays and generic instantiations.
pub(super) fn rewrite_sig(t: &mut TypeSig, gens: &[Genericized]) {
    // A direct `class T` / `valuetype T` for a genericized T -> T<true_types>.
    let args = match t {
        TypeSig::Class(TypeDefOrRef::TypeDef(td))
        | TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => gens
            .iter()
            .find(|g| Entry::ptr_eq(&g.type_def, td))
            .map(|g| g.true_types.clone()),
        _ => None,
    };
    if let Some(args) = args {
        let generic = Box::new(t.clone());
        *t = TypeSig::GenericInst { generic, args };
        return;
    }
    match t {
        TypeSig::SzArray(inner) => rewrite_sig(inner, gens),
        TypeSig::Array { element, .. } => rewrite_sig(element, gens),
        TypeSig::GenericInst { generic, args } => {
            rewrite_sig(generic, gens);
            for a in args.iter_mut() {
                rewrite_sig(a, gens);
            }
        }
        _ => {}
    }
}

/// Rewrites an instruction operand's token if it references a genericized type.
fn rewrite_token(op: &mut Operand, gens: &[Genericized], module: &mut Module) {
    let Operand::Token(tok) = op else {
        return;
    };
    let replacement = match tok {
        MemberToken::Field(f) => gen_of_field(f, gens).map(|g| {
            let fd = f.get();
            MemberToken::MemberRef(push_member_ref(
                module,
                g,
                &fd.name,
                MemberRefSig::Field(fd.signature.clone()),
            ))
        }),
        MemberToken::Method(m) => gen_of_method(m, gens).map(|g| {
            let md = m.get();
            MemberToken::MemberRef(push_member_ref(
                module,
                g,
                &md.name,
                MemberRefSig::Method(md.signature.clone()),
            ))
        }),
        MemberToken::TypeDef(td) => gens
            .iter()
            .find(|g| Entry::ptr_eq(&g.type_def, td))
            .map(|g| MemberToken::TypeSpec(g.spec.clone())),
        _ => None,
    };
    if let Some(new_tok) = replacement {
        *tok = new_tok;
    }
}

/// Adds a `MemberRef` for `name` on the genericized type's instantiation.
fn push_member_ref(
    module: &mut Module,
    g: &Genericized,
    name: &str,
    signature: MemberRefSig,
) -> Entry<MemberRef> {
    let member_ref = Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(g.spec.clone()),
        name: name.to_string(),
        signature,
        custom_attributes: Vec::new(),
    });
    module.member_refs.push(member_ref.clone());
    member_ref
}

/// The genericized type that declares `f`, if any.
fn gen_of_field<'a>(f: &Entry<Field>, gens: &'a [Genericized]) -> Option<&'a Genericized> {
    gens.iter().find(|g| {
        g.type_def
            .get()
            .fields
            .iter()
            .any(|gf| Entry::ptr_eq(gf, f))
    })
}

/// The genericized type that declares `m`, if any.
fn gen_of_method<'a>(m: &Entry<Method>, gens: &'a [Genericized]) -> Option<&'a Genericized> {
    gens.iter().find(|g| {
        g.type_def
            .get()
            .methods
            .iter()
            .any(|gm| Entry::ptr_eq(gm, m))
    })
}
