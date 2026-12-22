//! `bind class`: resolving an existing .NET type instead of registering one.

use proc_macro2::TokenStream;
use quote::quote;

use super::super::parse::{DotnetClass, Item, MethodDecl};
use super::signature_type;

/// The `MethodSig` a `bind class` method declares (receiver, return, params),
/// built against `__module`, to tell its overloads apart.
pub(super) fn declared_method_sig(m: &MethodDecl) -> syn::Result<TokenStream> {
    let ret = signature_type(&m.ret)?;
    let param_tys = m
        .params
        .iter()
        .map(|(_, t)| signature_type(t))
        .collect::<syn::Result<Vec<_>>>()?;
    let ctor = if m.instance {
        quote!(new_instance)
    } else {
        quote!(new_static)
    };
    Ok(quote!(::hao::dotnet::signature::MethodSig::#ctor(
        #ret,
        ::std::vec![#(#param_tys),*],
    )))
}

/// The method of `class_expr` (an `Entry<TypeDef>`) named `name` whose signature
/// is `sig`.
pub(super) fn find_declared_method(
    class_expr: TokenStream,
    name: &str,
    sig: TokenStream,
) -> TokenStream {
    quote! {{
        let __sig: ::hao::dotnet::signature::MethodSig = #sig;
        let __found = #class_expr
            .get()
            .methods
            .iter()
            .find(|__m| __m.get().name == #name && __m.get().signature == __sig)
            .cloned();
        __found
    }}
}

/// `bind class` — resolve an existing .NET type (never add it). Members are
/// signature-only: fields/props validate (and feed `DOTNET_FIELDS`) and methods
/// resolve to handles. The expression form returns the resolved `Entry<TypeDef>`;
/// `as RustName` generates a `DotnetType` binding with `bind(module)` + a handle
/// fn per declared method (but no `register`, since sig-only members can't create
/// the type).
pub(super) fn expand_bind(class: &DotnetClass) -> syn::Result<TokenStream> {
    let namespace = &class.namespace;
    let type_name = class.type_name.to_string();
    let full_name = format!("{}.{}", namespace.value(), type_name);

    let field_names: Vec<String> = class
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Field(f) => Some(f.name.to_string()),
            Item::Prop(p) => Some(p.name.to_string()),
            Item::Ctor(_) | Item::Method(_) => None,
        })
        .collect();
    let methods: Vec<&MethodDecl> = class
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Method(m) => Some(m),
            Item::Field(_) | Item::Prop(_) | Item::Ctor(_) => None,
        })
        .collect();

    let result_ty = quote!(
        ::hao::error::Result<::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>>
    );
    let not_found =
        |what: TokenStream| quote!(::hao::error::HaoError::NotFound(::std::format!(#what)));

    if let Some(rust_name) = &class.rust_name {
        let vis = &class.vis;
        // `as` form: a resolve-only binding (its `bind()` imports an existing
        // type; each declared method becomes a handle resolver).
        let method_fns = methods
            .iter()
            .map(|m| {
                let mname = &m.name;
                let mname_str = mname.to_string();
                let err = not_found(quote!(
                    "method `{}` with the declared signature on `{}`",
                    #mname_str,
                    <Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME
                ));
                let type_err = not_found(quote!(
                    "type `{}`",
                    <Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME
                ));
                let find = find_declared_method(quote!(__class), &mname_str, declared_method_sig(m)?);
                Ok(quote! {
                    /// Resolve this method of the bound type in `module`, by its
                    /// name and declared signature.
                    #[allow(non_snake_case, dead_code)]
                    #vis fn #mname(
                        module: &mut ::hao::Module,
                    ) -> ::hao::error::Result<::hao::dotnet::entries::Entry<::hao::dotnet::entries::Method>> {
                        let __module = module;
                        let __class = __module
                            .find_type_by_full_name(<Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
                            .ok_or_else(|| #type_err)?;
                        #find.ok_or_else(|| #err)
                    }
                })
            })
            .collect::<syn::Result<Vec<_>>>()?;
        Ok(quote! {
            #[allow(non_camel_case_types, dead_code)]
            #vis struct #rust_name;
            impl ::hao::dotnet::bind::DotnetType for #rust_name {
                const DOTNET_NAME: &'static str = #full_name;
                const DOTNET_FIELDS: &'static [&'static str] = &[ #(#field_names),* ];
            }
            #[allow(dead_code)]
            impl #rust_name {
                /// Resolve the existing .NET type as a `TypeDefOrRef` in `module`.
                #[allow(non_snake_case)]
                #vis fn bind(
                    module: &mut ::hao::Module,
                ) -> ::hao::error::Result<::hao::dotnet::entries::TypeDefOrRef> {
                    module.import_type(<Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
                }
                #(#method_fns)*
            }
        })
    } else {
        // Expression form: resolve the type and validate each declared member,
        // returning the resolved `Entry<TypeDef>`.
        let module = class
            .module
            .as_ref()
            .expect("bind expression form always has a module");
        let type_err = not_found(quote!("type `{}`", #full_name));
        let field_checks = field_names.iter().map(|n| {
            let err = not_found(quote!("field `{}` on `{}`", #n, #full_name));
            quote! {
                __class.get().find_field(#n).ok_or_else(|| #err)?;
            }
        });
        let method_checks = methods
            .iter()
            .map(|m| {
                let mname_str = m.name.to_string();
                let err = not_found(quote!(
                    "method `{}` with the declared signature on `{}`",
                    #mname_str,
                    #full_name
                ));
                let find =
                    find_declared_method(quote!(__class), &mname_str, declared_method_sig(m)?);
                Ok(quote! {
                    #find.ok_or_else(|| #err)?;
                })
            })
            .collect::<syn::Result<Vec<_>>>()?;
        Ok(quote! {{
            let __module = #module;
            (move || -> #result_ty {
                let __class = __module
                    .find_type_by_full_name(#full_name)
                    .ok_or_else(|| #type_err)?;
                #(#field_checks)*
                #(#method_checks)*
                ::core::result::Result::Ok(__class)
            })()
        }})
    }
}
