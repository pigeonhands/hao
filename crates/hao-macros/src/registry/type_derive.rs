//! `#[derive(TypeRegistry)]` — a *type registry* is an enum each of whose
//! variants names a .NET type in one assembly/namespace. The derive generates the
//! lookup/naming surface the rest of hao consumes, so hao's built-in BCL registry
//! (`SystemType`, …) and a user's own registry for a custom DLL are the same kind
//! of thing. It is self-contained (no `strum` needed).
//!
//! ```ignore
//! #[derive(TypeRegistry)]
//! #[registry(namespace = "MyGame.Core", module = SystemRuntime)]
//! enum MyGameType {
//!     Player,
//!     #[registry(value_type)] Vector3,
//!     #[registry(name = "List`1")] List,   // metadata name differs from the variant
//! }
//! ```
//!
//! Generates inherent `NAMESPACE`/`from_type_name`/`name`/`metadata_name`/`module`
//! (+ `to_well_known` and `From<Self> for WellKnown` when `#[registry(well_known =
//! Variant)]` ties the enum into hao's central `WellKnown` aggregate), and a
//! `TypeName` impl whose `is_value_type()` reports the `#[registry(value_type)]`
//! variants.

use darling::ast::Data;
use darling::{FromDeriveInput, FromVariant};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, DeriveInput, Ident, LitStr};

#[derive(FromDeriveInput)]
#[darling(attributes(registry), supports(enum_unit))]
struct Container {
    ident: Ident,
    data: Data<RegVariant, ()>,
    namespace: String,
    /// `module = <WellKnownModule>` — a built-in BCL assembly.
    #[darling(default)]
    module: Option<Ident>,
    /// `assembly = "Name"` — a custom DLL's assembly (alternative to `module`).
    #[darling(default)]
    assembly: Option<String>,
    #[darling(default)]
    well_known: Option<Ident>,
}

impl Container {
    /// The default-assembly expression for `module()`, and whether it is a custom
    /// (string) assembly. Exactly one of `module`/`assembly` must be set.
    fn assembly_expr(&self) -> syn::Result<(TokenStream, bool)> {
        match (&self.module, &self.assembly) {
            (Some(m), None) => Ok((
                quote!(::hao::dotnet::entries::well_known::WellKnownModule::#m),
                false,
            )),
            (None, Some(a)) => Ok((quote!(#a), true)),
            _ => Err(syn::Error::new_spanned(
                &self.ident,
                "TypeRegistry needs exactly one of `#[registry(module = <WellKnownModule>)]` \
                 or `#[registry(assembly = \"Name\")]`",
            )),
        }
    }
}

#[derive(FromVariant)]
#[darling(attributes(registry), forward_attrs(strum))]
struct RegVariant {
    ident: Ident,
    /// `#[registry(value_type)]` — the type is a struct/enum (not a class).
    #[darling(default)]
    value_type: bool,
    /// `#[registry(module = Assembly)]` — a type in a different assembly than its
    /// namespace's default.
    #[darling(default)]
    module: Option<Ident>,
    /// `#[registry(name = "List`1")]` — metadata name if it differs from the variant.
    #[darling(default)]
    name: Option<String>,
    /// Forwarded `#[strum(..)]` attrs, so an enum already carrying
    /// `#[strum(serialize = "List`1")]` migrates without adding `#[registry(name)]`.
    attrs: Vec<Attribute>,
}

impl RegVariant {
    /// The metadata name (arity suffix included): explicit `#[registry(name)]`,
    /// else a forwarded `#[strum(serialize = "..")]`, else the variant ident.
    fn metadata_name(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        for attr in &self.attrs {
            if attr.path().is_ident("strum") {
                let mut found = None;
                let _ = attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("serialize") {
                        if let Ok(lit) = meta.value().and_then(|v| v.parse::<LitStr>()) {
                            found = Some(lit.value());
                        }
                    }
                    Ok(())
                });
                if let Some(name) = found {
                    return name;
                }
            }
        }
        self.ident.to_string()
    }
}

pub fn expand(input: &DeriveInput) -> TokenStream {
    let container = match Container::from_derive_input(input) {
        Ok(c) => c,
        Err(e) => return e.write_errors(),
    };
    let (default_assembly, is_custom) = match container.assembly_expr() {
        Ok(x) => x,
        Err(e) => return e.to_compile_error(),
    };
    let Container {
        ident: name,
        data,
        namespace,
        well_known,
        ..
    } = container;
    let variants = data.take_enum().expect("supports(enum_unit)");

    // name ↔ variant, generated here (no `strum` dependency at the call site).
    let metadata_arms = variants.iter().map(|v| {
        let id = &v.ident;
        let s = v.metadata_name();
        quote!(Self::#id => #s,)
    });
    let from_arms = variants.iter().map(|v| {
        let id = &v.ident;
        let s = v.metadata_name();
        quote!(#s => ::core::option::Option::Some(Self::#id),)
    });

    let value_types: Vec<_> = variants
        .iter()
        .filter(|v| v.value_type)
        .map(|v| {
            let id = &v.ident;
            quote!(Self::#id)
        })
        .collect();
    let is_value_type_body = if value_types.is_empty() {
        quote!(false)
    } else {
        quote!(::core::matches!(self, #(#value_types)|*))
    };

    // Per-variant assembly overrides (BCL `WellKnownModule` only). A custom-
    // assembly registry's `module()` returns `&'static str`, so a WellKnownModule
    // override there would be a type mismatch — reject it.
    if is_custom {
        if let Some(v) = variants.iter().find(|v| v.module.is_some()) {
            return syn::Error::new_spanned(
                &v.ident,
                "a per-variant `#[registry(module = ..)]` override isn't supported with a \
                 custom `assembly = \"..\"` registry",
            )
            .to_compile_error();
        }
    }
    let module_overrides = variants.iter().filter_map(|v| {
        let id = &v.ident;
        v.module
            .as_ref()
            .map(|m| quote!(Self::#id => ::hao::dotnet::entries::well_known::WellKnownModule::#m,))
    });
    let module_ret_ty = if is_custom {
        quote!(&'static str)
    } else {
        quote!(::hao::dotnet::entries::well_known::WellKnownModule)
    };

    // `to_well_known` / `From<Self> for WellKnown` only when the enum is part of
    // hao's central aggregate (a custom registry sets no `well_known`).
    let well_known_impls = well_known.map(|wk| {
        quote! {
            impl #name {
                /// This type as a [`WellKnown`](::hao::dotnet::entries::well_known::WellKnown)
                /// — the const counterpart of `From`, for the signature tables.
                pub const fn to_well_known(self) -> ::hao::dotnet::entries::well_known::WellKnown {
                    ::hao::dotnet::entries::well_known::WellKnown::#wk(self)
                }
            }
            impl ::core::convert::From<#name> for ::hao::dotnet::entries::well_known::WellKnown {
                fn from(ty: #name) -> Self {
                    ::hao::dotnet::entries::well_known::WellKnown::#wk(ty)
                }
            }
        }
    });

    quote! {
        impl #name {
            /// The .NET namespace these types live in.
            pub const NAMESPACE: &'static str = #namespace;

            /// Parse a metadata type name into this registry type (arity suffix
            /// included, as in metadata: `List`1`).
            pub fn from_type_name(name: &str) -> ::core::option::Option<Self> {
                match name {
                    #(#from_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            /// The type name without the generic arity suffix, for display.
            pub fn name(&self) -> &'static str {
                let s = self.metadata_name();
                s.split('`').next().unwrap_or(s)
            }

            /// The type name as it appears in metadata, with a generic type's
            /// arity suffix (`List`1`).
            pub fn metadata_name(&self) -> &'static str {
                match self {
                    #(#metadata_arms)*
                }
            }

            /// The assembly this type is referenced from (a `WellKnownModule` for a
            /// BCL registry, or the custom DLL's assembly name).
            pub fn module(&self) -> #module_ret_ty {
                match self {
                    #(#module_overrides)*
                    #[allow(unreachable_patterns)]
                    _ => #default_assembly,
                }
            }
        }

        impl ::hao::dotnet::entries::well_known::TypeName for #name {
            fn type_name(&self) -> (::std::borrow::Cow<'_, str>, ::std::borrow::Cow<'_, str>) {
                (
                    ::std::borrow::Cow::Borrowed(#namespace),
                    ::std::borrow::Cow::Borrowed(self.metadata_name()),
                )
            }

            fn is_value_type(&self) -> bool {
                #is_value_type_body
            }
        }

        // A type import binds a `TypeSig`; its `class`/`valuetype` is derived from
        // the value-type flag. Lets a bare `import { <Type>; }` name this type.
        impl ::hao::dotnet::entries::well_known::RegistryImport for #name {
            type Imported = ::hao::dotnet::signature::TypeSig;
            fn import_into(
                self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<Self::Imported> {
                let is_vt = ::hao::dotnet::entries::well_known::TypeName::is_value_type(&self);
                // Smart resolution (existing ref / the type's own assembly / corlib),
                // the same path the well-known import uses — so a custom DLL's type
                // resolves against its assembly, not corlib.
                let t = module.import_type_in(self, self.module())?;
                ::core::result::Result::Ok(if is_vt {
                    ::hao::dotnet::signature::TypeSig::value_type(t)
                } else {
                    ::hao::dotnet::signature::TypeSig::class(t)
                })
            }
        }

        #well_known_impls
    }
}
