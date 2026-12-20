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
//! `namespace` is a string, or a `#[derive(NamespaceRegistry)]` variant
//! (`namespace = WellKnownNamespace::SystemText`), which also gives
//! `From<Self> for` that namespace enum. A nested registry names its enclosing
//! type's namespace; its types' metadata namespace stays empty.
//! `member_of = Aggregate` names the aggregate enum wrapping the registry, which
//! `enclosing`/`from_nested` return for a type nested in another registry's type.
//!
//! Generates inherent `NAMESPACE`/`metadata_namespace`/`from_type_name`/
//! `from_full_name`/`name`/`metadata_name`/`full_name` (a `const fn`)/`module`
//! (a `const fn`), `enclosing`/`from_nested` for nesting, a `TypeName` impl whose
//! `is_value_type()` reports the `#[registry(value_type)]` variants, and a
//! `RegistryImport` impl. The aggregate's `From<Self>` and `to_well_known` come
//! from the `NamespaceRegistry` that lists the registry.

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
    namespace: Namespace,
    /// `member_of = Aggregate` — the aggregate enum wrapping this registry
    /// (`WellKnown` for hao's catalog). `enclosing`/`from_nested` return it, so a
    /// registry nested in another registry's type can name its enclosing type.
    #[darling(default)]
    member_of: Option<syn::Path>,
    /// `module = <WellKnownModule>` — a built-in BCL assembly.
    #[darling(default)]
    module: Option<Ident>,
    /// `assembly = "Name"` — a custom DLL's assembly (alternative to `module`).
    #[darling(default)]
    assembly: Option<String>,
}

/// The registry's namespace: a string, or a namespace-registry variant
/// (`WellKnownNamespace::SystemText`), whose `name()` gives the string.
enum Namespace {
    Literal(String),
    Variant(syn::Path),
}

impl darling::FromMeta for Namespace {
    fn from_expr(expr: &syn::Expr) -> darling::Result<Self> {
        match expr {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => Ok(Self::Literal(s.value())),
            syn::Expr::Path(p) => Ok(Self::Variant(p.path.clone())),
            syn::Expr::Group(g) => Self::from_expr(&g.expr),
            _ => Err(darling::Error::unexpected_expr_type(expr)),
        }
    }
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
        self.try_metadata_name()
            .unwrap_or_else(|_| self.ident.to_string())
    }

    /// [`Self::metadata_name`], reporting a malformed forwarded
    /// `#[strum(serialize = ..)]` instead of falling back to the ident.
    fn try_metadata_name(&self) -> syn::Result<String> {
        if let Some(name) = &self.name {
            return Ok(name.clone());
        }
        for attr in &self.attrs {
            if attr.path().is_ident("strum") {
                let mut found = None;
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("serialize") {
                        found = Some(meta.value()?.parse::<LitStr>()?.value());
                    } else if meta.input.peek(syn::Token![=]) {
                        // Another `key = value` strum option: skip its value.
                        meta.value()?.parse::<syn::Expr>()?;
                    } else if meta.input.peek(syn::token::Paren) {
                        // A list option (`props(..)`): skip its contents.
                        let _contents;
                        syn::parenthesized!(_contents in meta.input);
                    }
                    Ok(())
                })?;
                if let Some(name) = found {
                    return Ok(name);
                }
            }
        }
        Ok(self.ident.to_string())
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
        member_of,
        ..
    } = container;
    let variants = data.take_enum().expect("supports(enum_unit)");
    if let Some(e) = variants.iter().find_map(|v| v.try_metadata_name().err()) {
        return e.to_compile_error();
    }

    let all_idents: Vec<_> = variants.iter().map(|v| &v.ident).collect();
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

    // The full metadata name, `const` either way. With a string namespace it is a
    // derive-time literal. A sibling-nested type is `<enclosing full name>/<name>`
    // (built from the sibling's name); a cross-enum-nested type uses the bare name
    // (its enclosing's full name is not known at this expansion); a top-level type
    // is `<namespace>.<name>`. With a namespace-registry variant the namespace isn't
    // a literal here, so the parts are joined at compile time instead.
    let by_ident: std::collections::HashMap<String, &RegVariant> =
        variants.iter().map(|v| (v.ident.to_string(), v)).collect();
    // A sibling-nested type's chain of enclosing siblings, outermost first
    // (`A/B/C` for `C` in `B` in `A`), and whether that chain starts at a
    // top-level type (else at a cross-enum-nested one, whose own enclosing
    // name is not known here).
    let sibling_chain = |v: &RegVariant| -> Result<(Vec<String>, bool), syn::Error> {
        let mut chain = vec![v.metadata_name()];
        let mut current = v;
        loop {
            match &current.nested_in {
                Some(p) if is_sibling(p) => {
                    let encl = by_ident[&p.get_ident().unwrap().to_string()];
                    if chain.len() > variants.len() {
                        return Err(syn::Error::new_spanned(p, "`nested_in` forms a cycle"));
                    }
                    chain.insert(0, encl.metadata_name());
                    current = encl;
                }
                Some(_) => return Ok((chain, false)),
                None => return Ok((chain, true)),
            }
        }
    };
    let chains = match variants
        .iter()
        .map(&sibling_chain)
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(chains) => chains,
        Err(e) => return e.to_compile_error(),
    };
    let full_name_arms = variants.iter().zip(&chains).map(|(v, (chain, top_level))| {
        let id = &v.ident;
        let joined = chain.join("/");
        let parts: Vec<TokenStream> = vec![quote!(#joined)];
        let top_level_or_sibling = *top_level;
        let full = match &namespace {
            Namespace::Literal(ns) => {
                let joined: String = parts.iter().map(|t| {
                    let lit: LitStr = syn::parse2(t.clone()).expect("a string literal");
                    lit.value()
                }).collect();
                let full = if ns.is_empty() || !top_level_or_sibling {
                    joined
                } else {
                    format!("{ns}.{joined}")
                };
                quote!(#full)
            }
            Namespace::Variant(path) if top_level_or_sibling => quote! {{
                const PARTS: &[&str] = &[#path.name(), ".", #(#parts),*];
                const BYTES: [u8; ::hao::dotnet::entries::well_known::const_str::concat_len(PARTS)] =
                    ::hao::dotnet::entries::well_known::const_str::concat(PARTS);
                ::hao::dotnet::entries::well_known::const_str::as_str(&BYTES)
            }},
            Namespace::Variant(_) => quote!(#joined),
        };
        quote!(Self::#id => #full,)
    });
    let namespace_value = match &namespace {
        Namespace::Literal(ns) => quote!(#ns),
        Namespace::Variant(path) => quote!(#path.name()),
    };
    // `From<Self>` into the namespace enum, when the namespace is one of its variants.
    let namespace_from = match &namespace {
        Namespace::Literal(_) => quote!(),
        Namespace::Variant(path) => {
            let mut ty = path.clone();
            ty.segments.pop();
            ty.segments.pop_punct();
            quote! {
                impl ::core::convert::From<#name> for #ty {
                    fn from(_: #name) -> Self {
                        #path
                    }
                }
            }
        }
    };

    // Nesting: `enclosing()` and `from_nested()` return the aggregate (`member_of`),
    // or `Self` when every enclosing type is a sibling variant. A registry nested in
    // another registry's types without `member_of` has neither.
    let nested: Vec<_> = variants.iter().filter(|v| v.nested_in.is_some()).collect();
    let aggregate = match &member_of {
        Some(agg) => Some(quote!(#agg)),
        None if nested
            .iter()
            .all(|v| is_sibling(v.nested_in.as_ref().unwrap())) =>
        {
            Some(quote!(Self))
        }
        None => None,
    };
    let nesting = aggregate.map(|agg| {
        let encl_of = |v: &RegVariant| {
            let encl = v.nested_in.as_ref().unwrap();
            if is_sibling(encl) {
                let eid = encl.get_ident().unwrap();
                quote!(::core::convert::Into::<#agg>::into(Self::#eid))
            } else {
                quote!(::core::convert::Into::<#agg>::into(#encl))
            }
        };
        let enclosing_arms = nested.iter().map(|v| {
            let id = &v.ident;
            let encl = encl_of(v);
            quote!(Self::#id => ::core::option::Option::Some(#encl),)
        });
        let from_nested_checks = nested.iter().map(|v| {
            let id = &v.ident;
            let meta = v.metadata_name();
            let encl = encl_of(v);
            quote! {
                if name == #meta && parent == #encl {
                    return ::core::option::Option::Some(Self::#id);
                }
            }
        });
        quote! {
            /// The type this one is nested in, or `None` for a top-level type.
            #[allow(unreachable_patterns)]
            pub fn enclosing(self) -> ::core::option::Option<#agg> {
                match self {
                    #(#enclosing_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            /// The type named `name` (as in metadata) nested in `parent`, if this
            /// registry has it.
            #[allow(unused_variables)]
            pub fn from_nested(parent: #agg, name: &str) -> ::core::option::Option<Self> {
                #(#from_nested_checks)*
                ::core::option::Option::None
            }
        }
    });

    // Per-variant namespace for `type_name()`: a nested type has an empty namespace
    // (it is scoped through its enclosing type), everything else uses the container's.
    let namespace_arms: Vec<_> = variants
        .iter()
        .filter(|v| v.nested_in.is_some())
        .map(|v| {
            let id = &v.ident;
            quote!(Self::#id => "",)
        })
        .collect();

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
            // The enclosing type resolves through its own `RegistryImport`, so an
            // enclosing type that is itself nested is scoped correctly too.
            quote! {
                Self::#id => {
                    let __encl = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                        #encl_expr, module,
                    )?;
                    let __encl = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&__encl)
                        .cloned()
                        .ok_or_else(|| ::hao::error::HaoError::Import(::std::format!(
                            "nested type {}: its enclosing type is not a class or value type",
                            #meta,
                        )))?;
                    module.import_nested_type(__encl, #meta)?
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
    // by the `NamespaceRegistry` derive that lists it.

    // The trait: `from_nested_in` matches a nested variant by its name and its
    // enclosing type's metadata namespace and name.
    let nested_in_checks = variants.iter().filter_map(|v| {
        let encl = v.nested_in.as_ref()?;
        let id = &v.ident;
        let meta = v.metadata_name();
        let encl = if is_sibling(encl) {
            let eid = encl.get_ident().unwrap();
            quote!(Self::#eid)
        } else {
            quote!(#encl)
        };
        Some(quote! {
            if name == #meta && is_enclosing(#encl.metadata_namespace(), #encl.metadata_name()) {
                return ::core::option::Option::Some(Self::#id);
            }
        })
    });

    quote! {
        #namespace_from

        impl ::hao::dotnet::entries::well_known::TypeRegistry for #name {
            type Module = #module_ret_ty;
            const NAMESPACE: &'static str = <#name>::NAMESPACE;

            fn metadata_namespace(&self) -> &'static str {
                <#name>::metadata_namespace(self)
            }

            fn metadata_name(&self) -> &'static str {
                <#name>::metadata_name(self)
            }

            fn module(&self) -> #module_ret_ty {
                <#name>::module(self)
            }

            fn from_full_name(namespace: &str, name: &str) -> ::core::option::Option<Self> {
                <#name>::from_full_name(namespace, name)
            }

            #[allow(unused_variables)]
            fn from_nested_in(
                name: &str,
                is_enclosing: impl ::core::ops::Fn(&str, &str) -> bool,
            ) -> ::core::option::Option<Self> {
                #(#nested_in_checks)*
                ::core::option::Option::None
            }
        }

        impl #name {
            /// Every type of the registry, in declaration order.
            pub const ALL: &'static [Self] = &[#(Self::#all_idents),*];

            /// The .NET namespace these types live in (a nested type's is its
            /// enclosing type's; see [`metadata_namespace`](Self::metadata_namespace)).
            pub const NAMESPACE: &'static str = #namespace_value;

            /// The namespace as metadata records it: empty for a nested type,
            /// which is scoped through its enclosing type.
            pub const fn metadata_namespace(&self) -> &'static str {
                match self {
                    #(#namespace_arms)*
                    #[allow(unreachable_patterns)]
                    _ => Self::NAMESPACE,
                }
            }

            #nesting

            /// The type `namespace.name` (as in metadata: `List`1`), if this
            /// registry has it. A nested type has no namespace of its own; find it
            /// through its enclosing type with `from_nested`.
            pub fn from_full_name(namespace: &str, name: &str) -> ::core::option::Option<Self> {
                Self::from_type_name(name).filter(|t| t.metadata_namespace() == namespace)
            }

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
                let __ns = self.metadata_namespace();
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
