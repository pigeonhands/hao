//! Lowering of the declaration blocks (types, imports, methods), params, the result slot and the catch handler.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

use super::super::imports::{import_method, import_type_sig};
use super::super::model::{Catch, Import, ManagedBody, MethodDecl, ThisParam, TypeDecl, TypeKind};
use super::super::parse::path_to_expr;
use super::idents::{group_method_ident, import_alias_ident, param_boundsig_ident, this_ident};
use crate::type_token::{Primitive, TypeToken};

/// The `register(T)` ensure step: create `T`'s .NET type if the module lacks it.
pub(super) fn ensure_registered(t: &Type, is_ensure: bool) -> TokenStream {
    if !is_ensure {
        return TokenStream::new();
    }
    quote! {
        if __module
            .find_type_by_full_name(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
            .is_none()
        {
            <#t>::register(__module)?;
        }
    }
}

pub(crate) fn call_kind(kind: &Ident) -> syn::Result<TokenStream> {
    Ok(match kind.to_string().as_str() {
        "static" => quote!(::hao::dotnet::il::CallKind::Static),
        "instance" => quote!(::hao::dotnet::il::CallKind::Instance),
        "virtual" => quote!(::hao::dotnet::il::CallKind::Virtual),
        "ctor" => quote!(::hao::dotnet::il::CallKind::Ctor),
        _ => {
            return Err(syn::Error::new(
                kind.span(),
                "call kind must be static/instance/virtual/ctor",
            ))
        }
    })
}

pub(super) fn emit_type_decls(types: &[TypeDecl]) -> TokenStream {
    let mut out = TokenStream::new();
    for t in types {
        let name = &t.name;
        let expr = &t.expr;
        let sig = match t.kind {
            TypeKind::Class => quote!(::hao::dotnet::signature::TypeSig::class(#expr)),
            TypeKind::ValueType => quote!(::hao::dotnet::signature::TypeSig::value_type(#expr)),
            TypeKind::Array => quote!(::hao::dotnet::signature::TypeSig::sz_array(#expr.clone())),
            TypeKind::Sig => quote!(::core::clone::Clone::clone(&#expr)),
        };
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }
    out
}

/// Lowers an `import { .. }` block: each entry is resolved against `__module`
/// (fallible, so it lives in the module-present closure) and bound to a local of
/// the same shape the `types {}` / `methods {}` blocks produce — a `TypeSig` for
/// a type, a `ManagedMethod` for a method — so the body references it identically.
pub(super) fn emit_import_decls(imports: &[Import]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for im in imports {
        match im {
            Import::Type {
                name,
                value_type,
                ty,
            } => {
                let sig = import_type_sig(ty, *value_type);
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name: ::hao::dotnet::signature::TypeSig = #sig;
                });
            }
            Import::Method {
                name,
                kind,
                wk,
                method_args,
            } => {
                let arg_sigs: Vec<TokenStream> = method_args.iter().map(|a| a.type_sig()).collect();
                let method = import_method(kind, quote!(#wk), &[], &arg_sigs)?;
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name: ::hao::dotnet::il::ManagedMethod = #method;
                });
            }
            // `class Type { [kind] M, .. }`: the type (usable in sigs) + its
            // methods, each bound under a name mangled by type so same-named
            // methods of different groups coexist. The call *form* is decided at
            // the call site — `Type.M(..)` is a no-receiver group call, `recv.M(..)`
            // a grouped instance call resolved by the receiver's type.
            Import::Group {
                type_name,
                ty,
                type_args,
                methods,
            } => {
                // The (open, for a generic group) type, usable in signatures and
                // as the open of a `Name<Args>` local type.
                let sig = import_type_sig(&path_to_expr(ty.clone()), false);
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #type_name: ::hao::dotnet::signature::TypeSig = #sig;
                });
                let arg_sigs: Vec<TokenStream> = type_args.iter().map(|a| a.type_sig()).collect();
                for (m, kind, wk) in methods {
                    let gid = group_method_ident(&type_name.to_string(), &m.to_string());
                    // A generic-instance group's methods are imported instantiated
                    // for the group's type arguments.
                    let method = import_method(kind, quote!(#wk), &arg_sigs, &[])?;
                    out.extend(quote! {
                        #[allow(non_snake_case, unused_variables)]
                        let #gid: ::hao::dotnet::il::ManagedMethod = #method;
                    });
                }
            }
            // `<Path>;` — bound via `RegistryImport`; a registry type yields a
            // `TypeSig`, a registry method a `ManagedMethod` (its Rust type picks
            // the impl). Used identically to a `type`/`class` or flat-method import.
            Import::Bare { name, path } => {
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                        #path, __module,
                    )?;
                });
            }
        }
    }
    Ok(out)
}

/// A second, unshadowable binding of every `types`/`methods`/`import` name
/// (see [`import_alias_ident`]), so a local of the body may reuse the name.
pub(super) fn emit_import_aliases(names: &[Ident]) -> TokenStream {
    let aliases = names.iter().map(import_alias_ident);
    quote! {
        #(
            #[allow(non_snake_case, unused_variables)]
            let #aliases = &#names;
        )*
    }
}

/// Binds each pre-built import method forwarded by `dotnet_class!`: `let name = expr;`.
pub(super) fn emit_imported(imported: &[(Ident, syn::Expr)]) -> TokenStream {
    let mut out = TokenStream::new();
    for (name, expr) in imported {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name = #expr;
        });
    }
    out
}

pub(super) fn emit_method_decls(methods: &[MethodDecl]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for m in methods {
        let name = &m.name;
        let expr = &m.expr;
        let kind = call_kind(&m.kind)?;
        // Clone the token rather than move it, so the same declared method can be
        // referenced by several bodies (and, for `dotnet_class!`, still flow into
        // the returned handle struct). Method tokens are cheap-`Clone` handles.
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::il::ManagedMethod =
                ::hao::dotnet::il::ManagedMethod::new(
                    ::core::clone::Clone::clone(&#expr),
                    #kind,
                );
        });
    }
    Ok(out)
}

/// Copy each argument into a named local: `this` (argument 0 of an instance
/// method) first, then the params from the next argument on.
pub(super) fn emit_params(this: Option<&ThisParam>, params: &[(Ident, TypeToken)]) -> TokenStream {
    let mut out = TokenStream::new();
    if let Some(this) = this {
        let sig = if this.ty.bind_type().is_some() {
            quote!(__boundsig_this.clone())
        } else {
            this.ty.type_sig()
        };
        let name = this_ident();
        out.extend(quote! {
            #[allow(unused_variables)]
            let #name: ::hao::dotnet::il::ManagedLocal = {
                let __local = ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldarg(0);
                __local.store(__e);
                __local
            };
        });
    }
    let first_param = u16::from(this.is_some());
    for (i, (name, ty)) in params.iter().enumerate() {
        let idx = i as u16 + first_param;
        // A `bind(T)`/`register(T)` param's TypeSig is resolved in the preamble;
        // others inline.
        let sig = if ty.bind_type().is_some() {
            let b = param_boundsig_ident(name);
            quote!(#b.clone())
        } else {
            ty.type_sig()
        };
        out.extend(quote! {
            // A param may be loaded only via `ldarg` (e.g. by `boxed_params()`),
            // leaving its named local binding unused; the slot is still declared.
            #[allow(unused_variables)]
            let #name: ::hao::dotnet::il::ManagedLocal = {
                let __local = ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldarg(#idx);
                __local.store(__e);
                __local
            };
        });
    }
    out
}

pub(super) fn emit_result_decl(mb: &ManagedBody) -> TokenStream {
    if let TypeToken::Void = mb.result {
        return quote! {
            let __result: ::hao::dotnet::il::ManagedLocal = ::hao::dotnet::il::ManagedLocal {
                index: 0,
                is_value_type: false,
                elem: ::hao::dotnet::il::ElemKind::None,
            };
            let _ = __result;
        };
    }
    // A `bind(T)` result reuses the module-resolved sig from the preamble.
    let sig = if mb.result.bind_type().is_some() {
        quote!(__boundsig_result.clone())
    } else {
        mb.result.type_sig()
    };
    match &mb.result_default {
        Some(def) => {
            let conv = mb.result.result_conv(Some(Primitive::I32));
            quote! {
                let __result: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldc_i4(#def);
                #conv
                __result.store(__e);
            }
        }
        None => quote! {
            #[allow(unused_variables)]
            let __result: ::hao::dotnet::il::ManagedLocal =
                ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
        },
    }
}

pub(super) fn emit_result_ret(result: &TypeToken) -> TokenStream {
    match result {
        TypeToken::Void => quote!(__e.ret();),
        _ => quote!(__result.load(__e); __e.ret();),
    }
}

pub(super) fn emit_catch(catch: &Option<Catch>) -> TokenStream {
    match catch {
        None => quote!(__e.pop();),
        Some(c) => {
            let binding = &c.binding;
            let body = &c.body;
            match &c.result_binding {
                Some(r) => quote! {
                    {
                        let #r: ::hao::dotnet::il::ManagedLocal = __result;
                        let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e;
                        #body
                    }
                },
                None => quote! {
                    { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
                },
            }
        }
    }
}
