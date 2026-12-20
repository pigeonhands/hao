//! `#[derive(NamespaceRegistry)]` — a *namespace registry* is an enum each of whose
//! variants names a .NET namespace and the type registry listing its types. From
//! it the derive generates the namespace surface and the *aggregate* enum that
//! wraps every listed type registry (hao's `WellKnown`), with the mapping between
//! the two both ways.
//!
//! ```ignore
//! #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, NamespaceRegistry)]
//! #[registry(types = GameType)]                      // the aggregate to generate
//! #[aggregate(derive(Debug, Copy, Clone, PartialEq))] // attributes for it
//! pub enum GameNamespace {
//!     #[registry(name = "Game.Core", types = CoreType, nested(CoreNested(CoreNestedType)))]
//!     Core,
//! }
//! ```
//!
//! A variant `V` with `types = T` adds the aggregate variant `V(T)`; each
//! `nested(NV(NT))` adds `NV(NT)` for a registry of types nested in `T`'s, which
//! is in the same namespace. Each listed registry names the variant as its
//! namespace (`#[registry(namespace = GameNamespace::Core)]`), checked at compile
//! time.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Attribute, DeriveInput, Ident, LitStr, Path};

/// One namespace: its name, its type registry and its nested type registries.
struct NamespaceVariant {
    ident: Ident,
    name: LitStr,
    types: Path,
    nested: Vec<(Ident, Path)>,
}

/// The `#[registry(..)]` on the enum: the aggregate, its `module()` type, and
/// an optional `from_type = path` that replaces the aggregate's
/// `TypeRegistry::from_type`.
struct Container {
    aggregate: Ident,
    module: TokenStream,
    from_type: Option<Path>,
}

fn parse_container(input: &DeriveInput) -> syn::Result<Container> {
    let mut aggregate = None;
    let mut module = None;
    let mut from_type = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("registry")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("types") {
                aggregate = Some(meta.value()?.parse::<Ident>()?);
            } else if meta.path.is_ident("from_type") {
                from_type = Some(meta.value()?.parse::<Path>()?);
            } else if meta.path.is_ident("module") {
                let path: Path = meta.value()?.parse()?;
                module = Some(quote!(#path));
            } else {
                return Err(meta
                    .error("expected `types = Aggregate`, `module = Type` or `from_type = path`"));
            }
            Ok(())
        })?;
    }
    let aggregate = aggregate.ok_or_else(|| {
        syn::Error::new_spanned(
            &input.ident,
            "NamespaceRegistry needs `#[registry(types = Aggregate)]`, the enum to generate",
        )
    })?;
    Ok(Container {
        aggregate,
        module: module
            .unwrap_or_else(|| quote!(::hao::dotnet::entries::well_known::WellKnownModule)),
        from_type,
    })
}

fn parse_variant(variant: &syn::Variant) -> syn::Result<NamespaceVariant> {
    if !matches!(variant.fields, syn::Fields::Unit) {
        return Err(syn::Error::new_spanned(
            variant,
            "a namespace variant has no fields",
        ));
    }
    let (mut name, mut types, mut nested) = (None, None, Vec::new());
    for attr in variant
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("registry"))
    {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                name = Some(meta.value()?.parse::<LitStr>()?);
            } else if meta.path.is_ident("types") {
                types = Some(meta.value()?.parse::<Path>()?);
            } else if meta.path.is_ident("nested") {
                // nested(Variant(Registry), ..)
                meta.parse_nested_meta(|entry| {
                    let ident = entry.path.require_ident()?.clone();
                    let content;
                    syn::parenthesized!(content in entry.input);
                    nested.push((ident, content.parse::<Path>()?));
                    Ok(())
                })?;
            } else {
                return Err(meta.error(
                    "expected `name = \"..\"`, `types = Registry` or `nested(Variant(Registry), ..)`",
                ));
            }
            Ok(())
        })?;
    }
    let missing = |what| syn::Error::new_spanned(&variant.ident, format!("missing `{what}`"));
    Ok(NamespaceVariant {
        ident: variant.ident.clone(),
        name: name.ok_or_else(|| missing("#[registry(name = \"..\")]"))?,
        types: types.ok_or_else(|| missing("#[registry(types = Registry)]"))?,
        nested,
    })
}

/// `WellKnown` → `well_known`, for the `to_well_known` conversion's name.
fn snake_case(ident: &Ident) -> String {
    let mut out = String::new();
    for (i, c) in ident.to_string().chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            input,
            "NamespaceRegistry is for enums",
        ));
    };
    let Container {
        aggregate: agg,
        module,
        from_type,
    } = parse_container(input)?;
    let namespaces = data
        .variants
        .iter()
        .map(parse_variant)
        .collect::<syn::Result<Vec<_>>>()?;
    let ns = &input.ident;
    let vis = &input.vis;
    let to_agg = format_ident!("to_{}", snake_case(&agg));
    // `#[aggregate(..)]` attributes are the aggregate's own.
    let agg_attrs = input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("aggregate"))
        .map(|a: &Attribute| {
            let inner = a.meta.require_list().map(|l| l.tokens.clone())?;
            Ok(quote!(#[#inner]))
        })
        .collect::<syn::Result<Vec<_>>>()?;

    let idents: Vec<_> = namespaces.iter().map(|n| &n.ident).collect();
    let names: Vec<_> = namespaces.iter().map(|n| &n.name).collect();

    // Every registry the aggregate wraps: (variant, registry, namespace, nested).
    let mut wrapped = Vec::new();
    for n in &namespaces {
        wrapped.push((n.ident.clone(), n.types.clone(), n, false));
        for (ident, ty) in &n.nested {
            wrapped.push((ident.clone(), ty.clone(), n, true));
        }
    }

    let all_variants: Vec<_> = wrapped.iter().map(|(v, ..)| v).collect();
    let all_types: Vec<_> = wrapped.iter().map(|(_, ty, ..)| ty).collect();
    let agg_variants = wrapped.iter().map(|(v, ty, n, nested)| {
        let doc = if *nested {
            format!("A type nested in a `{}` type.", n.name.value())
        } else {
            format!("A type in the `{}` namespace.", n.name.value())
        };
        quote!(#[doc = #doc] #v(#ty),)
    });
    let namespace_arms = wrapped.iter().map(|(v, _, n, _)| {
        let nid = &n.ident;
        quote!(#agg::#v(_) => #ns::#nid,)
    });
    let checks = wrapped.iter().map(|(_, ty, n, _)| {
        let nid = &n.ident;
        let msg = format!(
            "a registry listed under `{nid}` must say `#[registry(namespace = {ns}::{nid})]`"
        );
        quote! {
            ::core::assert!(
                ::hao::dotnet::entries::well_known::const_str::eq(#ty::NAMESPACE, #ns::#nid.name()),
                #msg
            );
        }
    });
    let from_full_name_arms = namespaces.iter().map(|n| {
        let (nid, ty) = (&n.ident, &n.types);
        quote!(#ns::#nid => #agg::#nid(#ty::from_full_name(namespace, name)?),)
    });
    let enclosing_arms = wrapped.iter().map(|(v, _, _, nested)| {
        if *nested {
            quote!(#agg::#v(t) => t.enclosing(),)
        } else {
            quote!(#agg::#v(_) => ::core::option::Option::None,)
        }
    });
    let from_nested_checks = wrapped.iter().filter(|w| w.3).map(|(v, ty, _, _)| {
        quote! {
            if let ::core::option::Option::Some(t) = #ty::from_nested(parent, name) {
                return ::core::option::Option::Some(#agg::#v(t));
            }
        }
    });
    let delegate = |body: TokenStream| {
        let arms = wrapped
            .iter()
            .map(|(v, _, _, _)| quote!(#agg::#v(t) => #body,));
        quote!(match self { #(#arms)* })
    };
    let metadata_full_name = delegate(quote!((t.metadata_namespace(), t.metadata_name())));
    let full_name = delegate(quote!((t.metadata_namespace(), t.name())));
    let module_of = delegate(quote!(t.module()));
    let is_value_type = delegate(quote!(
        <_ as ::hao::dotnet::entries::well_known::TypeName>::is_value_type(t)
    ));
    let metadata_namespace = delegate(quote!(t.metadata_namespace()));
    let metadata_name = delegate(quote!(t.metadata_name()));
    let import = delegate(quote!(
        ::hao::dotnet::entries::well_known::RegistryImport::import_into(t, module)
    ));
    let nested_in_tries = wrapped.iter().map(|(v, ty, _, _)| {
        quote! {
            if let ::core::option::Option::Some(t) =
                <#ty as ::hao::dotnet::entries::well_known::TypeRegistry>::from_nested_in(name, &is_enclosing)
            {
                return ::core::option::Option::Some(#agg::#v(t));
            }
        }
    });
    let from_type_override = from_type.map(|f| {
        quote! {
            fn from_type(ty: &::hao::dotnet::entries::TypeDefOrRef) -> ::core::option::Option<Self> {
                #f(ty)
            }
        }
    });
    let conversions = wrapped.iter().map(|(v, ty, _, _)| {
        quote! {
            impl #ty {
                #[doc = concat!("This type as a [`", stringify!(#agg), "`]; the `const` counterpart of `From`.")]
                pub const fn #to_agg(self) -> #agg {
                    #agg::#v(self)
                }
            }
            impl ::core::convert::From<#ty> for #agg {
                fn from(t: #ty) -> Self {
                    #agg::#v(t)
                }
            }
        }
    });

    Ok(quote! {
        impl #ns {
            /// Every namespace, in declaration order.
            pub const ALL: &'static [Self] = &[#(Self::#idents),*];

            /// The namespace's .NET name, e.g. `"System.Text"`.
            pub const fn name(self) -> &'static str {
                match self {
                    #(Self::#idents => #names,)*
                }
            }

            /// The namespace named `name`, if the registry has it.
            pub fn from_name(name: &str) -> ::core::option::Option<Self> {
                match name {
                    #(#names => ::core::option::Option::Some(Self::#idents),)*
                    _ => ::core::option::Option::None,
                }
            }
        }

        impl ::core::fmt::Display for #ns {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.name())
            }
        }

        // Each listed registry names this namespace.
        const _: () = { #(#checks)* };

        #(#agg_attrs)*
        #vis enum #agg {
            #(#agg_variants)*
        }

        impl #agg {
            /// Every type of every listed registry, nested ones included.
            pub fn all() -> impl ::core::iter::Iterator<Item = Self> {
                ::core::iter::empty()
                    #( .chain(<#all_types>::ALL.iter().map(|t| #agg::#all_variants(*t))) )*
            }

            /// The namespace the type is declared in; a nested type's is its
            /// enclosing type's.
            pub fn namespace(self) -> #ns {
                match self {
                    #(#namespace_arms)*
                }
            }

            /// The type `namespace.name`, as in metadata (a generic type's `name`
            /// carries its arity suffix: ``List`1``). A nested type is found with
            /// [`from_nested`](Self::from_nested) instead.
            pub fn from_full_name(namespace: &str, name: &str) -> ::core::option::Option<Self> {
                ::core::option::Option::Some(match #ns::from_name(namespace)? {
                    #(#from_full_name_arms)*
                })
            }

            /// The type this one is nested in, or `None` for a top-level type.
            pub fn enclosing(self) -> ::core::option::Option<Self> {
                match self {
                    #(#enclosing_arms)*
                }
            }

            /// The type named `name` nested in `parent`, if the registry has it.
            #[allow(unused_variables)]
            pub fn from_nested(parent: Self, name: &str) -> ::core::option::Option<Self> {
                #(#from_nested_checks)*
                ::core::option::Option::None
            }

            /// Identity: the `const` counterpart of `From`/`Into`, so the aggregate
            /// and a bare registry variant are interchangeable in `const` tables.
            pub const fn #to_agg(self) -> Self {
                self
            }

            /// The `(namespace, name)` pair as metadata has it, with a generic
            /// type's arity suffix; a nested type's namespace is empty.
            pub fn metadata_full_name(&self) -> (&'static str, &'static str) {
                #metadata_full_name
            }

            /// The `(namespace, name)` pair for display, without the arity suffix.
            pub fn full_name(&self) -> (&'static str, &'static str) {
                #full_name
            }

            /// The type name without arity, e.g. `"Nullable"`.
            pub fn type_name(&self) -> &'static str {
                self.full_name().1
            }

            /// The assembly the type lives in.
            pub fn module(&self) -> #module {
                #module_of
            }
        }

        impl ::hao::dotnet::entries::well_known::TypeName for #agg {
            fn type_name(&self) -> (::std::borrow::Cow<'_, str>, ::std::borrow::Cow<'_, str>) {
                let (namespace, name) = self.metadata_full_name();
                (::std::borrow::Cow::Borrowed(namespace), ::std::borrow::Cow::Borrowed(name))
            }

            fn is_value_type(&self) -> bool {
                #is_value_type
            }
        }

        impl ::hao::dotnet::entries::well_known::NamespaceRegistry for #ns {
            type Types = #agg;
            const ALL: &'static [Self] = <#ns>::ALL;

            fn name(self) -> &'static str {
                <#ns>::name(self)
            }

            fn from_name(name: &str) -> ::core::option::Option<Self> {
                <#ns>::from_name(name)
            }

            fn of(ty: #agg) -> Self {
                ty.namespace()
            }
        }

        impl ::hao::dotnet::entries::well_known::RegistryImport for #agg {
            type Imported = ::hao::dotnet::signature::TypeSig;

            fn import_into(
                self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<Self::Imported> {
                #import
            }
        }

        impl ::hao::dotnet::entries::well_known::TypeRegistry for #agg {
            type Module = #module;
            // The aggregate spans namespaces.
            const NAMESPACE: &'static str = "";

            fn metadata_namespace(&self) -> &'static str {
                #metadata_namespace
            }

            fn metadata_name(&self) -> &'static str {
                #metadata_name
            }

            fn module(&self) -> #module {
                <#agg>::module(self)
            }

            fn from_full_name(namespace: &str, name: &str) -> ::core::option::Option<Self> {
                <#agg>::from_full_name(namespace, name)
            }

            fn from_nested_in(
                name: &str,
                is_enclosing: impl ::core::ops::Fn(&str, &str) -> bool,
            ) -> ::core::option::Option<Self> {
                #(#nested_in_tries)*
                ::core::option::Option::None
            }

            #from_type_override
        }

        impl ::core::convert::From<#agg> for #ns {
            fn from(t: #agg) -> Self {
                t.namespace()
            }
        }

        #(#conversions)*
    })
}
