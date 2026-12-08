//! `dotnet_class!` code generation.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

use super::parse::{Body, DotnetClass, TyTok};

/// Reconstruct `params(name: ty, ..)` for forwarding into the body macros.
fn params_section(params: &[(Ident, TyTok)]) -> TokenStream {
    let pairs = params.iter().map(|(n, t)| quote!(#n : #t));
    quote!(params(#(#pairs),*))
}

pub fn expand(class: &DotnetClass) -> syn::Result<TokenStream> {
    let module = &class.module;
    let namespace = &class.namespace;
    let type_name = class.type_name.to_string();

    // Phase 1: bind chain/expr bodies in the caller's context.
    let mut binds = TokenStream::new();
    for m in &class.methods {
        let name = &m.name;
        match &m.body {
            Body::Chain(tokens) => {
                let params = params_section(&m.params);
                binds.extend(quote! {
                    #[allow(non_snake_case)]
                    let #name = ::hao::callchain! { @from_class #params, #tokens };
                });
            }
            Body::Expr(expr) => {
                binds.extend(quote! {
                    #[allow(non_snake_case)]
                    let #name = #expr;
                });
            }
            // managed bodies are built during registration (phase 2).
            Body::Managed(_) => {}
        }
    }

    // Phase 2: register each method in declaration order.
    let mut registers = TokenStream::new();
    for m in &class.methods {
        let name = &m.name;
        let name_str = name.to_string();
        let ret = m.ret.type_sig()?;
        let param_tys = m
            .params
            .iter()
            .map(|(_, t)| t.type_sig())
            .collect::<syn::Result<Vec<_>>>()?;
        let body_expr = match &m.body {
            Body::Managed(tokens) => {
                let params = params_section(&m.params);
                quote!(::hao::managed_body! { @from_class #params, #tokens })
            }
            // chain/expr: use the phase-1 binding.
            Body::Chain(_) | Body::Expr(_) => quote!(#name),
        };
        let attr = m.unmanaged.then(|| quote! {
            __method = __method.with_attribute(__module.corlib_attribute(
                ::hao::dotnet::entries::well_known::SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute,
            )?);
        });
        registers.extend(quote! {
            #[allow(unused_mut)]
            let mut __method = ::hao::dotnet::entries::Method::public_static(
                #name_str,
                ::hao::dotnet::signature::MethodSig::new_static(
                    #ret,
                    ::std::vec![#(#param_tys),*],
                ),
            )
            .with_body(#body_expr);
            #attr
            #[allow(non_snake_case, unused_variables)]
            let #name = ::hao::dotnet::il::MemberToken::Method(__class.add_method(__method));
        });
    }

    Ok(quote! {{
        #binds
        let __module = #module;
        (move || -> ::hao::error::Result<
            ::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>,
        > {
            let __class = __module.add_static_class(#namespace, #type_name)?;
            #registers
            Ok(__class)
        })()
    }})
}
