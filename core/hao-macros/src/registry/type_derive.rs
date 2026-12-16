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
//!     Image,
//!     #[registry(name = "Format", nested_in = Image, value_type)] ImageFormat, // nested
//! }
//! ```
//!
//! A `#[registry(nested_in = Enclosing)]` variant is a nested type (`Enclosing.Name`),
//! where `Enclosing` is a sibling variant: it has an empty namespace, its `full_name()`
//! is `<enclosing full name>/<name>`, and it imports through its enclosing type.
//!
//! Generates inherent `NAMESPACE`/`from_type_name`/`name`/`metadata_name`/`full_name`
//! (a `const fn`)/`module` (a `const fn`),
//! a `TypeName` impl whose `is_value_type()` reports the `#[registry(value_type)]`
//! variants, and a `RegistryImport` impl. A built-in BCL sub-enum's
//! `to_well_known`/`From<Self> for WellKnown` are generated separately by
//! `well_known_namespaces!` from the namespace table, so the derive needs no
//! knowledge of the central `WellKnown` aggregate.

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
    /// `#[registry(nested_in = Enclosing)]` — this is a nested type, enclosed by
    /// `Enclosing`. A nested type has an empty namespace and is referenced through its
    /// enclosing type. `Enclosing` is a sibling variant of this enum (e.g.
    /// `nested_in = Image` → `Godot.Image/Format`, with a const `full_name()`), or a
    /// cross-enum path (e.g. `nested_in = SystemTextType::StringBuilder`).
    #[darling(default)]
    nested_in: Option<syn::Path>,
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
    // variant ident → metadata name, for resolving an enclosing sibling's name when
    // building a nested type's full name at derive time (keeps `full_name()` const).
    let meta_by_ident: std::collections::HashMap<String, String> = variants
        .iter()
        .map(|v| (v.ident.to_string(), v.metadata_name()))
        .collect();
    // A `nested_in` path is a *sibling* enclosing type when it is a single ident
    // naming another variant of this enum (then `full_name()` can be built as a const
    // literal); otherwise it is a *cross-enum* path (e.g. `SystemTextType::StringBuilder`).
    let is_sibling = |p: &syn::Path| {
        p.get_ident()
            .is_some_and(|id| meta_by_ident.contains_key(&id.to_string()))
    };
    // A single-ident `nested_in` that is not a sibling variant is a typo.
    if let Some(v) = variants.iter().find(|v| {
        v.nested_in
            .as_ref()
            .is_some_and(|p| p.get_ident().is_some() && !is_sibling(p))
    }) {
        let encl = v.nested_in.as_ref().unwrap();
        return syn::Error::new_spanned(
            encl,
            "a single-ident `nested_in` must name a sibling variant; use a path \
             (e.g. `OtherEnum::Variant`) for a cross-enum enclosing type",
        )
        .to_compile_error();
    }

    // The full metadata name as a derive-time literal (so `full_name()` stays const).
    // A sibling-nested type is `<enclosing full name>/<name>` (built from the sibling's
    // name); a cross-enum-nested type uses the bare name (its enclosing's full name is
    // not known at this expansion); a top-level type is `<namespace>.<name>`.
    let full_name_arms = variants.iter().map(|v| {
        let id = &v.ident;
        let meta = v.metadata_name();
        let full = match &v.nested_in {
            Some(p) if is_sibling(p) => {
                let encl_meta = &meta_by_ident[&p.get_ident().unwrap().to_string()];
                if namespace.is_empty() {
                    format!("{encl_meta}/{meta}")
                } else {
                    format!("{namespace}.{encl_meta}/{meta}")
                }
            }
            Some(_) => meta, // cross-enum: bare name
            None if namespace.is_empty() => meta,
            None => format!("{namespace}.{meta}"),
        };
        quote!(Self::#id => #full,)
    });

    // Per-variant namespace for `type_name()`: a nested type has an empty namespace
    // (it is scoped through its enclosing type), everything else uses the container's.
    let namespace_arms = variants.iter().filter(|v| v.nested_in.is_some()).map(|v| {
        let id = &v.ident;
        quote!(Self::#id => "",)
    });

    // `RegistryImport` arms for nested variants: import the enclosing type, then a
    // `TypeRef` scoped to it. Non-nested variants fall through to the flat resolver.
    // The enclosing value is `Self::<Variant>` for a sibling, or the path itself for a
    // cross-enum enclosing type.
    let nested_import_arms = variants.iter().filter_map(|v| {
        v.nested_in.as_ref().map(|encl| {
            let id = &v.ident;
            let meta = v.metadata_name();
            let encl_expr = if is_sibling(encl) {
                let eid = encl.get_ident().unwrap();
                quote!(Self::#eid)
            } else {
                quote!(#encl)
            };
            quote! {
                Self::#id => {
                    let __encl = #encl_expr;
                    let __er = module.import_type_in(__encl, __encl.module())?;
                    module.import_nested_type(__er, #meta)?
                }
            }
        })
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

    // `to_well_known` / `From<Self> for WellKnown` for a BCL sub-enum are generated
    // by `well_known_namespaces!` from the namespace table (the single home of the
    // variant↔sub-enum binding), so the derive needs no `well_known = ..` attribute.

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

            /// The full metadata name `namespace.name` as one `'static` string
            /// (just the name for a nested type, whose namespace is empty). `const`
            /// so it can seed a `static`/`const`, e.g. a lazily-resolved binding.
            pub const fn full_name(&self) -> &'static str {
                match self {
                    #(#full_name_arms)*
                }
            }

            /// The assembly this type is referenced from (a `WellKnownModule` for a
            /// BCL registry, or the custom DLL's assembly name). `const` so a
            /// custom registry's assembly name can seed a `static`/`const`.
            pub const fn module(&self) -> #module_ret_ty {
                match self {
                    #(#module_overrides)*
                    #[allow(unreachable_patterns)]
                    _ => #default_assembly,
                }
            }
        }

        impl ::hao::dotnet::entries::well_known::TypeName for #name {
            fn type_name(&self) -> (::std::borrow::Cow<'_, str>, ::std::borrow::Cow<'_, str>) {
                let __ns = match self {
                    #(#namespace_arms)*
                    #[allow(unreachable_patterns)]
                    _ => #namespace,
                };
                (
                    ::std::borrow::Cow::Borrowed(__ns),
                    ::std::borrow::Cow::Borrowed(self.metadata_name()),
                )
            }

            fn is_value_type(&self) -> bool {
                #is_value_type_body
            }
        }

        // The metadata name as `&'static str` (the conversion `strum`'s
        // `IntoStaticStr` used to provide), so downstreams keeping that contract
        // keep working now that the catalog is strum-free.
        impl ::core::convert::From<&#name> for &'static str {
            fn from(v: &#name) -> &'static str {
                v.metadata_name()
            }
        }
        impl ::core::convert::From<#name> for &'static str {
            fn from(v: #name) -> &'static str {
                v.metadata_name()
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
                // A nested type imports through its enclosing type; everything else
                // uses smart resolution (existing ref / the type's own assembly /
                // corlib), so a custom DLL's type resolves against its assembly.
                let t = match self {
                    #(#nested_import_arms)*
                    #[allow(unreachable_patterns)]
                    _ => module.import_type_in(self, self.module())?,
                };
                ::core::result::Result::Ok(if is_vt {
                    ::hao::dotnet::signature::TypeSig::value_type(t)
                } else {
                    ::hao::dotnet::signature::TypeSig::class(t)
                })
            }
        }
    }
}
