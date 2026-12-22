//! The fallible preamble that resolves the recorded needs against the module.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Type;

use super::super::model::ManagedBody;
use super::ctx::{LowerCtx, Needs};
use super::decls::ensure_registered;
use super::idents::{
    construct_ctor_ident, construct_fields_ident, construct_sig_ident, group_method_ident,
    new_obj_ident, param_boundsig_ident, type_token_ident, type_token_resolve,
};

/// For each `new <Type>(..)` arity used, the group's constructor to `newobj`:
/// the member whose call kind (from the catalog, or a `ctor` keyword) is
/// [`Ctor`](hao::dotnet::il::CallKind::Ctor) and whose signature takes that
/// many parameters (the first imported, among several). The kind is the
/// catalog's, known only once the members are imported, so the choice is made
/// here rather than at expansion.
pub(super) fn emit_new_objs(needs: &Needs, ctx: &LowerCtx) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for (type_name, arity) in &needs.new_objs {
        let t = type_name.to_string();
        let Some(members) = ctx.members.get(&t) else {
            return Err(syn::Error::new(
                type_name.span(),
                format!("`new {t}(..)` needs a `{t}` group in `import {{ .. }}`"),
            ));
        };
        let candidates = members.iter().map(|m| group_method_ident(&t, m));
        let name = new_obj_ident(&t, *arity);
        let missing = format!(
            "`new {t}(..)`: the `{t}` group imports no constructor taking {arity} argument(s)"
        );
        out.extend(quote! {
            #[allow(non_snake_case)]
            // A member is a `ManagedMethod`, or a reference to one when
            // `dotnet_class!` forwards it; the typed `let` derefs either.
            let #name: ::hao::dotnet::il::ManagedMethod = [#({
                let __c: &::hao::dotnet::il::ManagedMethod = &#candidates;
                __c
            }),*]
                .into_iter()
                .find(|__m| {
                    __m.kind == ::hao::dotnet::il::CallKind::Ctor
                        && __m.token.method_sig().is_some_and(|__s| __s.params.len() == #arity)
                })
                .cloned()
                .ok_or_else(|| ::hao::error::HaoError::NotFound(#missing.to_owned()))?;
        });
    }
    Ok(out)
}

/// The resolved `TypeSig` of the bound type `T` (after registering it first
/// for `register(T)`).
fn bound_type_sig(t: &Type) -> TokenStream {
    quote!(::hao::dotnet::signature::TypeSig::of_type(
        &__module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?,
    ))
}

/// The preamble that resolves everything the lowered body recorded in
/// [`Needs`] — bound params/results, `new(..)` constructors and fields,
/// `obj.Field`/`Type::Field` tokens, cast/box/`newarr` type tokens and the
/// data-init helper methods — against `__module` (fallible — `?`).
pub(super) fn emit_preamble(
    mb: &ManagedBody,
    needs: &Needs,
    ctx: &LowerCtx,
) -> syn::Result<TokenStream> {
    let mut out = emit_new_objs(needs, ctx)?;

    // Every bound param → a resolved `TypeSig`, first registering the type
    // (register(T)) if the module lacks it.
    for (name, ty) in &mb.params {
        let Some(t) = ty.bind_type() else {
            continue;
        };
        let b = param_boundsig_ident(name);
        let ensure = ensure_registered(t, ty.is_ensure());
        let sig = bound_type_sig(t);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let #b: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }

    // A `bind(T)`/`register(T)` receiver → a resolved `TypeSig` for `this`.
    if let Some(this) = &mb.this {
        if let Some(t) = this.ty.bind_type() {
            let ensure = ensure_registered(t, this.ty.is_ensure());
            let sig = bound_type_sig(t);
            out.extend(quote! {
                #ensure
                #[allow(non_snake_case)]
                let __boundsig_this: ::hao::dotnet::signature::TypeSig = #sig;
            });
        }
    }

    // A `bind(T)`/`register(T)` result type → a resolved `TypeSig` for the slot.
    if let Some(t) = mb.result.bind_type() {
        let ensure = ensure_registered(t, mb.result.is_ensure());
        let sig = bound_type_sig(t);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let __boundsig_result: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }

    // Each `new(..)`: the target's `TypeSig`, its parameterless `.ctor` and the
    // (field token, constant) pairs from `value.dotnet_object()`.
    for c in &needs.constructs {
        let (t, value) = (&c.owner, &c.value);
        let sig = construct_sig_ident(c.id);
        let ctor = construct_ctor_ident(c.id);
        let cfields = construct_fields_ident(c.id);
        let ensure = ensure_registered(t, c.is_ensure);
        let type_sig = bound_type_sig(t);
        let name = quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let #sig: ::hao::dotnet::signature::TypeSig = #type_sig;
            // A class is `newobj`ed through its parameterless constructor; a
            // value type is zero-initialized in place (`None`).
            #[allow(non_snake_case)]
            let #ctor: ::core::option::Option<::hao::dotnet::entries::Entry<::hao::dotnet::entries::Method>> =
                if ::core::matches!(#sig, ::hao::dotnet::signature::TypeSig::ValueType(_)) {
                    ::core::option::Option::None
                } else {
                    let __ctor = __module
                        .find_type_by_full_name(#name)
                        .and_then(|__t| {
                            __t.get().methods.iter().find(|__m| {
                                let __m = __m.get();
                                __m.name == ".ctor"
                                    && __m.signature.params.is_empty()
                                    && __m.signature.flags.contains(
                                        ::hao::dotnet::signature::SignatureFlags::HAS_THIS,
                                    )
                            }).cloned()
                        })
                        .ok_or_else(|| {
                            ::hao::error::HaoError::NotFound(::std::format!("parameterless `.ctor` on `{}`", #name))
                        })?;
                    ::core::option::Option::Some(__ctor)
                };
            #[allow(non_snake_case)]
            let #cfields: ::std::vec::Vec<(
                ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field>,
                ::hao::dotnet::il::Const,
            )> = {
                let mut __v = ::std::vec::Vec::new();
                for (__name, __val) in ::hao::dotnet::bind::DotnetObject::dotnet_object(#value).fields {
                    let __c = match __val {
                        ::hao::dotnet::bind::DotnetValue::Const(c) => c,
                        _ => return ::core::result::Result::Err(::hao::error::HaoError::NotFound(
                            ::std::format!(
                                "construct: field `{}` of `{}` is not a constant (nested objects/arrays are a follow-up)",
                                __name, #name,
                            ),
                        )),
                    };
                    let __f = __module.find_field(#name, &__name).ok_or_else(|| {
                        ::hao::error::HaoError::NotFound(::std::format!("field `{}` on `{}`", __name, #name))
                    })?;
                    __v.push((__f, __c));
                }
                __v
            };
        });
    }

    // Field tokens for every `obj.Field` access, resolved on the obj's bound type.
    for f in &needs.fields {
        let (token, owner) = (&f.token, &f.owner);
        let field_str = f.field.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field> =
                __module.find_field(#owner, #field_str)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "field `{}` on `{}`", #field_str, #owner,
                    )))?;
        });
    }

    // Static field tokens for every `Type::Field`, resolved on the bound type's
    // `TypeSig` (a `types`/`import` name): a field the module defines, or else
    // the catalog's field of that name on an imported type, as a member
    // reference.
    for (token, type_name, field) in &needs.static_fields {
        let field_str = field.to_string();
        let type_str = type_name.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::il::MemberToken = {
                let __owner = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#type_name)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "`{}` is not a class/value type, so it has no static field `{}`",
                        #type_str, #field_str,
                    )))?
                    .clone();
                let __full = __owner.full_name();
                match __module.find_field(&__full, #field_str) {
                    ::core::option::Option::Some(__field) => {
                        ::hao::dotnet::il::MemberToken::from(__field)
                    }
                    ::core::option::Option::None => {
                        let __known = <::hao::dotnet::entries::well_known::WellKnown
                            as ::hao::dotnet::entries::well_known::TypeRegistry>::from_type(&__owner)
                            .and_then(|__declaring| {
                                ::hao::dotnet::entries::well_known::WellKnownField::from_declaring_and_name(
                                    __declaring, #field_str,
                                )
                            })
                            .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                                "static field `{}` on `{}`: the module does not define it \
                                 and the well-known fields do not list it",
                                #field_str, __full,
                            )))?;
                        __module.import_well_known_field(__known)?
                    }
                }
            };
        });
    }

    // Type tokens for `box`/`newarr`/`as`/`as!`/`is`/object-array auto-box: one
    // `MemberToken` per distinct type (a corlib type for a primitive, a bound
    // `TypeSig`'s `TypeDefOrRef` for a named type).
    for (key, ty) in &needs.type_tokens {
        let id = type_token_ident(key);
        let Some(resolve) = type_token_resolve(ty) else {
            continue;
        };
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #id: ::hao::dotnet::il::MemberToken = #resolve;
        });
    }

    // Well-known method tokens for the data-init forms, imported once when used.
    if needs.type_of {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __gettypefromhandle: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::Type(
                        ::hao::dotnet::entries::well_known::TypeMethod::GetTypeFromHandle,
                    ),
                )?;
        });
    }
    if needs.init_array {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __init_array: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::RuntimeHelpers(
                        ::hao::dotnet::entries::well_known::RuntimeHelpersMethod::InitializeArray,
                    ),
                )?;
        });
    }

    Ok(out)
}
