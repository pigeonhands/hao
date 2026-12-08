//! `#[derive(DotnetObject)]` — generate a `hao::dotnet::bind::DotnetObject`
//! impl from a struct's fields, replacing the former `vm_object!` function
//! macro.
//!
//! ```ignore
//! #[derive(DotnetObject)]
//! #[dotnet(name = "Game.Player")]      // optional; defaults to the struct name
//! struct Player {
//!     #[dotnet(rename = "Health")]     // optional; defaults to the field name
//!     health: i32,
//!     #[dotnet(rename = "Name")]
//!     name: String,
//! }
//! ```
//!
//! Each field is converted with `hao::dotnet::bind::IntoDotnetValue`. See
//! `hao::dotnet::bind` for a runnable example that resolves the derived value
//! against a `Module`, and the `hao-vm` `object_input` example for the full
//! round-trip against a loaded module.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitStr};

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;

    // Container attribute `#[dotnet(name = "Ns.Type")]`; default = struct name.
    let mut type_name: Option<LitStr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("dotnet") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("name") {
                    type_name = Some(meta.value()?.parse()?);
                    Ok(())
                } else {
                    Err(meta.error("unknown `dotnet` attribute (expected `name`)"))
                }
            })?;
        }
    }

    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "DotnetObject can only be derived for structs",
        ));
    };
    let Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "DotnetObject requires a struct with named fields",
        ));
    };

    // The .NET type's full name.
    let type_name = match type_name {
        Some(lit) => quote!(#lit),
        None => {
            let s = name.to_string();
            quote!(#s)
        }
    };

    // One (name, value) entry per field; `#[dotnet(rename = "..")]` overrides the
    // .NET field name.
    let mut fields = Vec::new();
    for field in &named.named {
        let ident = field.ident.as_ref().expect("named field");
        let mut net_name: Option<LitStr> = None;
        for attr in &field.attrs {
            if attr.path().is_ident("dotnet") {
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("rename") {
                        net_name = Some(meta.value()?.parse()?);
                        Ok(())
                    } else {
                        Err(meta.error("unknown `dotnet` field attribute (expected `rename`)"))
                    }
                })?;
            }
        }
        let net_name = match net_name {
            Some(lit) => quote!(#lit),
            None => {
                let s = ident.to_string();
                quote!(#s)
            }
        };
        fields.push(quote! {
            (
                ::core::convert::Into::into(#net_name),
                ::hao::dotnet::bind::IntoDotnetValue::into_dotnet_value(self.#ident),
            )
        });
    }

    Ok(quote! {
        impl ::hao::dotnet::bind::DotnetObject for #name {
            fn dotnet_object(self) -> ::hao::dotnet::bind::DotnetInstance {
                ::hao::dotnet::bind::DotnetInstance {
                    type_name: ::core::convert::Into::into(#type_name),
                    fields: ::std::vec![ #(#fields),* ],
                }
            }
        }
    })
}
