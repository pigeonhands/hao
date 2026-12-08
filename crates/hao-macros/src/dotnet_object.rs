//! `#[derive(DotnetObject)]` — generate a `hao::dotnet::bind::DotnetObject`
//! impl from a struct's fields, replacing the former `vm_object!` function
//! macro. `#[dotnet(name = "Ns.Type")]` sets the .NET type's full name (default:
//! the struct name); `#[dotnet(rename = "F")]` on a field sets its .NET field
//! name. Each field is converted with `hao::dotnet::bind::IntoDotnetValue`.
//!
//! This is a *general* "bind a Rust value to a .NET object" interface — it is
//! not tied to any one consumer. `dotnet_object(self)` just returns a
//! `DotnetInstance` (a .NET type full-name plus its field values), which is
//! plain data. Whatever needs a described .NET object consumes it: `hao-vm`
//! resolves it against a loaded `Module` and runs methods on the materialized
//! object, and an IL emitter such as `managed_body!` could use the same
//! description to construct the object in emitted IL.
//!
//! ```ignore
//! use hao::dotnet::bind::{DotnetObject, DotnetValue};
//! use hao::dotnet::il::Const;
//!
//! #[derive(DotnetObject)]
//! #[dotnet(name = "Game.Player")]      // optional; defaults to the struct name
//! struct Player {
//!     #[dotnet(rename = "Health")]     // optional; defaults to the field name
//!     health: i32,
//!     name: String,
//! }
//!
//! // The derive only *describes* the value — a type name plus field values:
//! let instance = Player { health: 100, name: "hero".into() }.dotnet_object();
//! assert_eq!(instance.type_name, "Game.Player");
//! assert_eq!(instance.fields[0], ("Health".into(), DotnetValue::Const(Const::I4(100))));
//! ```
//!
//! See `hao::dotnet::bind` for the interface and a runnable example that
//! resolves the description against a `Module`; `hao_vm::IntoVmObject` and the
//! `hao-vm` `object_input` example show one consumer running methods on it.
//! (This crate can't depend on `hao`, so the snippet above is `ignore`d here.)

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
    // .NET field name. `net_names` keeps just the .NET names for the type-level
    // `DotnetType::DOTNET_FIELDS` schema.
    let mut fields = Vec::new();
    let mut net_names = Vec::new();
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
        net_names.push(net_name);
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

        impl ::hao::dotnet::bind::DotnetType for #name {
            const DOTNET_NAME: &'static str = #type_name;
            const DOTNET_FIELDS: &'static [&'static str] = &[ #(#net_names),* ];
        }
    })
}
