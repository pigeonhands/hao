//! Names of generated bindings and keys for the types the preamble resolves.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, ToTokens};
use syn::{Ident, Type};

use crate::type_token::TypeToken;

/// A generated binding name built from user-chosen parts. Each part is
/// prefixed with its length, so distinct part lists never produce the same
/// identifier (`a_b` + `c` and `a` + `b_c` stay apart).
pub(super) fn mangled(prefix: &str, parts: &[&str]) -> Ident {
    let mut name = format!("__{prefix}");
    for part in parts {
        name.push_str(&format!("_{}{}", part.len(), part));
    }
    format_ident!("{}", name)
}

/// The preamble binding of a `bind(T)` parameter's resolved `TypeSig`.
pub(super) fn param_boundsig_ident(name: &Ident) -> Ident {
    mangled("boundsig_param", &[&name.to_string()])
}

/// The preamble binding of a resolved static field token for `Type::field`.
pub(super) fn static_field_token_ident(type_name: &Ident, field: &Ident) -> Ident {
    mangled("sfield", &[&type_name.to_string(), &field.to_string()])
}

/// The preamble binding of a resolved type token (`box`/`newarr`/cast target).
pub(super) fn type_token_ident(key: &str) -> Ident {
    mangled("tt", &[key])
}

/// The preamble binding for `new <Type>(..)` with `arity` arguments: the
/// group's constructor taking that many, picked by its catalog call kind.
pub(super) fn new_obj_ident(type_name: &str, arity: usize) -> Ident {
    mangled("new", &[type_name, &arity.to_string()])
}

/// A second binding of the `types`/`methods`/`import` name `name`, which no
/// local of the body can shadow: the lowered body reads imports through it.
pub(super) fn import_alias_ident(name: &Ident) -> Ident {
    let mut alias = mangled("n", &[&name.to_string()]);
    alias.set_span(name.span());
    alias
}

/// The local bound for a grouped method, mangled by type so that same-named
/// methods of different grouped types (e.g. three `GetName`s) coexist. Shared
/// with `dotnet_class!`'s bridge so the forwarded name matches the body's.
pub(crate) fn group_method_ident(type_name: &str, m: &str) -> Ident {
    mangled("g", &[type_name, m])
}

/// A stable key for a [`TypeToken`] usable as a type-token preamble binding
/// name; `None` for the shapes that have no type token (`bind(T)`, a managed
/// reference, `()`).
pub(super) fn type_token_key(ty: &TypeToken) -> Option<String> {
    Some(match ty {
        TypeToken::Primitive(p) => p.keyword().into(),
        TypeToken::Named(id) => format!("named_{id}"),
        // A constructed type is keyed by its spelling, each character outside
        // identifiers written as its code point.
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. } => {
            let mut key = String::from("sig_");
            for c in ty.to_token_stream().to_string().chars() {
                match c {
                    c if c.is_ascii_alphanumeric() => key.push(c),
                    ' ' => {}
                    other => key.push_str(&format!("_{:x}_", other as u32)),
                }
            }
            key
        }
        TypeToken::ByRef(_) | TypeToken::Bind(_) | TypeToken::Register(_) | TypeToken::Void => {
            return None
        }
    })
}

/// The fallible preamble expression resolving `ty` to a [`MemberToken`] type
/// token: a corlib type for a primitive, the `TypeDefOrRef` of a
/// `types`/`import`-bound `TypeSig` for a `Named` one, and a type
/// specification of its signature for a constructed type. `None` for the
/// shapes [`type_token_key`] has no key for.
pub(super) fn type_token_resolve(ty: &TypeToken) -> Option<TokenStream> {
    Some(match ty {
        TypeToken::Primitive(p) => {
            let id = format_ident!("{}", p.system_type());
            quote!(::hao::dotnet::il::MemberToken::from(
                __module.corlib_type(::hao::dotnet::entries::well_known::SystemType::#id)?,
            ))
        }
        TypeToken::Named(id) => quote!(::hao::dotnet::il::MemberToken::from(
            ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#id)
                .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                    "`{}` is not a class/value type", ::core::stringify!(#id),
                )))?
                .clone(),
        )),
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. } => {
            let signature = ty.type_sig();
            quote!(::hao::dotnet::il::MemberToken::for_type(&#signature))
        }
        TypeToken::ByRef(_) | TypeToken::Bind(_) | TypeToken::Register(_) | TypeToken::Void => {
            return None
        }
    })
}

/// Whether a `box x` on a local of this type emits a `box` (a value type) rather
/// than loading a reference as-is. A `Named` type is assumed to be a value type
/// (the user asked to box it).
pub(super) fn boxes_as_value(ty: &TypeToken) -> bool {
    match ty {
        TypeToken::Primitive(p) => p.is_value_type(),
        TypeToken::Named(_) => true,
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. }
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => false,
    }
}

/// The group a receiver of this declared type dispatches grouped calls through:
/// a `types`/`import` name, or a generic instance's open type.
pub(super) fn group_key(ty: &TypeToken) -> Option<String> {
    match ty {
        TypeToken::Named(id) => Some(id.to_string()),
        TypeToken::Generic { open_type, .. } => Some(open_type.to_string()),
        TypeToken::Primitive(_)
        | TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => None,
    }
}

/// The name the receiver of an instance method is bound to in the body.
pub(super) fn this_ident() -> Ident {
    format_ident!("this")
}

/// `<T as DotnetType>::DOTNET_NAME` — the full name of a bound type.
pub(super) fn bound_type_name(t: &Type) -> TokenStream {
    quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
}

/// The preamble `let`s for a `new(..)` target: its resolved `TypeSig`, its
/// parameterless `.ctor` token and the resolved (field token, constant) pairs.
pub(super) fn construct_sig_ident(id: usize) -> Ident {
    format_ident!("__csig_{}", id)
}
pub(super) fn construct_ctor_ident(id: usize) -> Ident {
    format_ident!("__ctor_{}", id)
}
pub(super) fn construct_fields_ident(id: usize) -> Ident {
    format_ident!("__cfields_{}", id)
}
