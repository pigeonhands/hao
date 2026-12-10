//! `#[derive(MethodRegistry)]` — a *method registry* is an enum whose variants
//! name the methods of one declaring type, each carrying its signature in a
//! `#[sig(..)]` attribute (the signature can't be an enum discriminant, since
//! those must be const expressions). The derive generates the naming + call-kind +
//! signature surface and a `RegistryImport` impl, so a custom DLL's methods import
//! the same way hao's built-in `WellKnownMethod`s do.
//!
//! ```ignore
//! #[derive(MethodRegistry)]
//! #[registry(on = MyGameType::Player)]   // declaring type (any `TypeName`)
//! enum PlayerMethod {
//!     #[sig(instance "Respawn" () -> void)]
//!     Respawn,
//!     #[sig(instance "TakeDamage" (i32, { MyGameType::Vector3 }) -> bool)]
//!     TakeDamage,
//! }
//! ```
//!
//! A `#[sig(..)]` is `<kind> "<name>" ( <ty>, .. ) -> <ty>` where `<kind>` is
//! `static`/`instance`/`virtual`/`ctor` and a `<ty>` is a primitive (`i32`,
//! `string`, `void`, …), a `[<ty>]` sz-array, or `{ <TypeName expr> }` naming
//! another registry type (resolved via `RegistryImport`, so its class/valuetype is
//! derived).

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, DeriveInput, Expr, Ident, LitStr, Token};

/// A method's parsed `#[sig(..)]`.
struct Sig {
    kind: Ident,
    name: LitStr,
    /// Method generic parameters (`<T, U>`), referenced by `(generic T)`.
    generics: Vec<Ident>,
    params: Vec<SigType>,
    ret: SigType,
}

impl Parse for Sig {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `static`/`virtual` are reserved keywords, so accept them as idents.
        let kind: Ident = input.call(Ident::parse_any)?;
        match kind.to_string().as_str() {
            "static" | "instance" | "virtual" | "ctor" => {}
            _ => {
                return Err(syn::Error::new(
                    kind.span(),
                    "method kind must be static/instance/virtual/ctor",
                ))
            }
        }
        // Optional method generics: `<T, U>`.
        let mut generics = Vec::new();
        if input.peek(Token![<]) {
            input.parse::<Token![<]>()?;
            while !input.peek(Token![>]) {
                generics.push(input.parse()?);
                if input.peek(Token![,]) {
                    input.parse::<Token![,]>()?;
                }
            }
            input.parse::<Token![>]>()?;
        }
        let name: LitStr = input.parse()?;
        let content;
        parenthesized!(content in input);
        let params = content
            .parse_terminated(SigType::parse, Token![,])?
            .into_iter()
            .collect();
        input.parse::<Token![->]>()?;
        let ret: SigType = input.parse()?;
        Ok(Sig {
            kind,
            name,
            generics,
            params,
            ret,
        })
    }
}

/// A signature type: a primitive, a `[T]` sz-array, `{ expr }` naming a type, or
/// `(generic T)` a method generic parameter.
enum SigType {
    Prim(&'static str),
    Array(Box<SigType>),
    Named(Expr),
    Generic(Ident),
}

impl Parse for SigType {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(syn::token::Bracket) {
            let inner;
            bracketed!(inner in input);
            return Ok(SigType::Array(Box::new(inner.parse()?)));
        }
        if input.peek(syn::token::Brace) {
            let inner;
            braced!(inner in input);
            return Ok(SigType::Named(inner.parse()?));
        }
        // `(generic T)` — a method generic parameter, by name.
        if input.peek(syn::token::Paren) {
            let inner;
            parenthesized!(inner in input);
            let kw: Ident = inner.parse()?;
            if kw != "generic" {
                return Err(syn::Error::new(
                    kw.span(),
                    "expected `generic` in `(generic T)`",
                ));
            }
            return Ok(SigType::Generic(inner.parse()?));
        }
        let id: Ident = input.parse()?;
        let prim = match id.to_string().as_str() {
            "void" => "VOID",
            "bool" => "BOOL",
            "char" => "CHAR",
            "i32" => "INT32",
            "i64" => "INT64",
            "f64" => "FLOAT64",
            "nint" => "NATIVE_INT",
            "string" => "STRING",
            "object" => "OBJECT",
            other => {
                return Err(syn::Error::new(
                    id.span(),
                    format!(
                    "unknown signature type `{other}` (use a primitive, `[T]`, or `{{ Type }}`)"
                ),
                ))
            }
        };
        Ok(SigType::Prim(prim))
    }
}

impl SigType {
    /// An expression of type `Result<TypeSig>` (named types resolve against the
    /// module via `RegistryImport`, hence fallible). `generics` is the method's
    /// generic parameter list, for resolving `(generic T)` to its `MVar` index.
    fn to_type_sig(&self, generics: &[Ident]) -> syn::Result<TokenStream> {
        Ok(match self {
            SigType::Prim(name) => {
                let id = Ident::new(name, proc_macro2::Span::call_site());
                quote!(::core::result::Result::Ok(::hao::dotnet::signature::TypeSig::#id))
            }
            SigType::Array(inner) => {
                let inner = inner.to_type_sig(generics)?;
                quote!((#inner).map(::hao::dotnet::signature::TypeSig::sz_array))
            }
            SigType::Named(expr) => {
                // A registry type → its TypeSig (class/valuetype derived).
                quote!(::hao::dotnet::entries::well_known::RegistryImport::import_into(#expr, module))
            }
            SigType::Generic(name) => {
                let idx = generics.iter().position(|g| g == name).ok_or_else(|| {
                    syn::Error::new(name.span(), format!("unknown method generic `{name}`"))
                })? as u32;
                quote!(::core::result::Result::Ok(::hao::dotnet::signature::TypeSig::MVar(#idx)))
            }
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
        syn::Error::new_spanned(name, "MethodRegistry needs `#[registry(on = <Type>)]`")
    })?;

    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "MethodRegistry can only be derived for enums",
        ));
    };

    // Per variant: its `#[sig(..)]`.
    let mut arms = Vec::new();
    for variant in &data.variants {
        let vname = &variant.ident;
        let sig_attr = variant
            .attrs
            .iter()
            .find(|a| a.path().is_ident("sig"))
            .ok_or_else(|| syn::Error::new_spanned(variant, "each variant needs a `#[sig(..)]`"))?;
        let sig: Sig = sig_attr.parse_args()?;
        let name_lit = &sig.name;
        let kind = &sig.kind;
        let call_kind = match kind.to_string().as_str() {
            "static" => quote!(::hao::dotnet::il::CallKind::Static),
            "instance" => quote!(::hao::dotnet::il::CallKind::Instance),
            "virtual" => quote!(::hao::dotnet::il::CallKind::Virtual),
            "ctor" => quote!(::hao::dotnet::il::CallKind::Ctor),
            _ => unreachable!("validated in Sig::parse"),
        };
        let has_this = kind != "static";
        let ret = sig.ret.to_type_sig(&sig.generics)?;
        let params = sig
            .params
            .iter()
            .map(|p| p.to_type_sig(&sig.generics))
            .collect::<syn::Result<Vec<_>>>()?;
        let sig_ctor = if has_this {
            quote!(::hao::dotnet::signature::MethodSig::new_instance)
        } else {
            quote!(::hao::dotnet::signature::MethodSig::new_static)
        };
        let generic_count = sig.generics.len() as u32;
        arms.push(quote! {
            Self::#vname => {
                let ret = (#ret)?;
                let params = ::std::vec![ #( (#params)? ),* ];
                #[allow(unused_mut)]
                let mut signature = #sig_ctor(ret, params);
                signature.generic_param_count = #generic_count;
                (#name_lit, #call_kind, signature)
            }
        });
    }

    Ok(quote! {
        impl ::hao::dotnet::entries::well_known::RegistryImport for #name {
            type Imported = ::hao::dotnet::il::ManagedMethod;
            fn import_into(
                self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<Self::Imported> {
                let (name, kind, signature) = match self { #(#arms),* };
                // Resolve the declaring type (adding its reference) via the smart
                // registry path, against its own assembly — so a custom DLL's type
                // resolves correctly, not just BCL/corlib ones.
                let decl_ty = #on;
                let declaring = module.import_type_in(decl_ty, decl_ty.module())?;
                let token = module.import_method_on(&declaring, name, signature)?;
                ::core::result::Result::Ok(::hao::dotnet::il::ManagedMethod::new(token, kind))
            }
        }
    })
}
