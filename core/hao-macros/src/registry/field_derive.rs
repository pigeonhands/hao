//! `#[derive(FieldRegistry)]` — a *field registry* is an enum whose variants name the
//! fields of one declaring type, each carrying its field signature in a `#[field(..)]`
//! attribute. Like `#[derive(MethodRegistry)]`, it serves two consumers: a
//! `RegistryImport` impl (the metadata path — a field `MemberToken` against a parsed
//! `Module`) and inherent `const`/emit methods (naming + emitting `ldfld`/`stfld`
//! directly against an `Emitter`, no body macro).
//!
//! ```ignore
//! #[derive(FieldRegistry)]
//! #[registry(on = MyGameType::Player)]
//! enum PlayerField {
//!     #[field("Health" : i32)]        Health,
//!     #[field(static "MaxLevel" : i32)] MaxLevel,   // a static field
//! }
//! ```
//!
//! A `#[field(<static?> "<name>" : <ty>)]` reuses the `MethodRegistry` signature-type
//! grammar for `<ty>` (primitive, `[T]`, `{ Type }`, …).

use proc_macro2::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{DeriveInput, Expr, LitStr, Token};

use crate::registry::method_derive::SigType;

/// A field's parsed `#[field(..)]`.
struct FieldDef {
    is_static: bool,
    name: LitStr,
    ty: SigType,
}

impl Parse for FieldDef {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let is_static = if input.peek(Token![static]) {
            input.parse::<Token![static]>()?;
            true
        } else {
            false
        };
        let name: LitStr = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: SigType = input.parse()?;
        Ok(FieldDef {
            is_static,
            name,
            ty,
        })
    }
}

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;

    // Container `#[registry(on = <TypeName expr>)]`: the declaring type.
    let mut on: Option<Expr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("registry") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("on") {
                    on = Some(meta.value()?.parse()?);
                    Ok(())
                } else {
                    Err(meta.error("unknown `registry` attribute (expected `on`)"))
                }
            })?;
        }
    }
    let on = on.ok_or_else(|| {
        syn::Error::new_spanned(name, "FieldRegistry needs `#[registry(on = <Type>)]`")
    })?;

    // Declaring type recovered from the `on` variant path (e.g. `MyGameType::Player`
    // → `MyGameType`), so `declaring()` can hand it back.
    let declaring_type: Option<syn::Path> = match &on {
        Expr::Path(ep) if ep.path.segments.len() >= 2 => {
            let mut p = ep.path.clone();
            p.segments = p
                .segments
                .iter()
                .take(p.segments.len() - 1)
                .cloned()
                .collect();
            Some(p)
        }
        _ => None,
    };

    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "FieldRegistry can only be derived for enums",
        ));
    };

    let mut import_arms = Vec::new();
    let mut name_arms = Vec::new();
    let mut static_arms = Vec::new();
    let mut from_name_arms = Vec::new();
    for variant in &data.variants {
        let vname = &variant.ident;
        let attr = variant
            .attrs
            .iter()
            .find(|a| a.path().is_ident("field"))
            .ok_or_else(|| {
                syn::Error::new_spanned(variant, "each variant needs a `#[field(..)]`")
            })?;
        let field: FieldDef = attr.parse_args()?;
        let name_lit = &field.name;
        let is_static = field.is_static;
        let ty = field.ty.to_type_sig(&[], &[])?;
        name_arms.push(quote!(Self::#vname => #name_lit,));
        static_arms.push(quote!(Self::#vname => #is_static,));
        from_name_arms.push(quote!(#name_lit => ::core::option::Option::Some(Self::#vname),));
        import_arms.push(quote! {
            Self::#vname => {
                let __ty = (#ty)?;
                (#name_lit, ::hao::dotnet::signature::FieldSig { ty: __ty })
            }
        });
    }

    let declaring_fn = declaring_type.as_ref().map(|ty| {
        quote! {
            /// The declaring type (the `on` type) as a value.
            pub const fn declaring(&self) -> #ty {
                #on
            }
        }
    });

    Ok(quote! {
        impl #name {
            /// The field's metadata name.
            pub const fn field_name(&self) -> &'static str {
                match self {
                    #(#name_arms)*
                }
            }

            /// The variant for the field named `name`, if this type declares one.
            pub fn from_field_name(name: &str) -> ::core::option::Option<Self> {
                match name {
                    #(#from_name_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            /// Whether the field is `static` (accessed via `ldsfld`/`stsfld`).
            pub const fn is_static(&self) -> bool {
                match self {
                    #(#static_arms)*
                }
            }

            #declaring_fn

            /// Import the field and emit a load (`ldsfld` for a static field, else
            /// `ldfld`) against the emitter, in one call — no body macro needed.
            pub fn emit_load(
                self,
                module: &mut ::hao::Module,
                e: &mut ::hao::dotnet::il::Emitter,
            ) -> ::hao::error::Result<()> {
                let is_static = self.is_static();
                let token = ::hao::dotnet::entries::well_known::RegistryImport::import_into(self, module)?;
                if is_static { e.ldsfld(token); } else { e.ldfld(token); }
                ::core::result::Result::Ok(())
            }

            /// Import the field and emit a store (`stsfld` for a static field, else
            /// `stfld`) against the emitter.
            pub fn emit_store(
                self,
                module: &mut ::hao::Module,
                e: &mut ::hao::dotnet::il::Emitter,
            ) -> ::hao::error::Result<()> {
                let is_static = self.is_static();
                let token = ::hao::dotnet::entries::well_known::RegistryImport::import_into(self, module)?;
                if is_static { e.stsfld(token); } else { e.stfld(token); }
                ::core::result::Result::Ok(())
            }
        }

        // The field imports to a `MemberToken` (field) against a parsed module.
        impl ::hao::dotnet::entries::well_known::RegistryImport for #name {
            type Imported = ::hao::dotnet::il::MemberToken;
            fn import_into(
                self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<Self::Imported> {
                let (name, signature) = match self { #(#import_arms),* };
                // The declaring type resolves through its own `RegistryImport`, so a
                // nested one is scoped to its enclosing type and a custom DLL's
                // resolves against its assembly.
                let declaring = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                    #on, module,
                )?;
                let declaring = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&declaring)
                    .cloned()
                    .ok_or_else(|| {
                        ::hao::error::HaoError::Import(::std::format!(
                            "field {name}: its declaring type is not a class or value type"
                        ))
                    })?;
                module.import_field_on(&declaring, name, signature)
            }
        }
    })
}
