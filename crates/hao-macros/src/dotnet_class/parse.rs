//! `dotnet_class!` grammar: the parsed AST and its `syn` `Parse` impls.

use proc_macro2::TokenStream;
use quote::{quote, ToTokens};
use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Expr, Ident, LitStr, Token};

pub(super) mod kw {
    syn::custom_keyword!(chain);
    syn::custom_keyword!(managed);
    syn::custom_keyword!(unmanaged_callers_only);
}

/// A Rust type token in a method signature (the `@ty` mapping).
pub(super) enum TyTok {
    /// `i32`/`i64`/`nint`/`f64`/`bool`/`object`/`string`.
    Named(Ident),
    /// `[T]` — a single-dimension array.
    Array(Box<TyTok>),
    /// `{ expr }` — an arbitrary `TypeSig` expression.
    Expr(Expr),
    /// `()` — void (return type only).
    Void,
}

impl Parse for TyTok {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(syn::token::Bracket) {
            let inner;
            syn::bracketed!(inner in input);
            Ok(TyTok::Array(Box::new(inner.parse()?)))
        } else if input.peek(syn::token::Brace) {
            let inner;
            braced!(inner in input);
            Ok(TyTok::Expr(inner.parse()?))
        } else if input.peek(syn::token::Paren) {
            let inner;
            parenthesized!(inner in input);
            if !inner.is_empty() {
                return Err(inner.error("expected `()` for void"));
            }
            Ok(TyTok::Void)
        } else {
            Ok(TyTok::Named(input.parse()?))
        }
    }
}

impl TyTok {
    /// The `TypeSig` this token denotes.
    pub(super) fn type_sig(&self) -> syn::Result<TokenStream> {
        Ok(match self {
            TyTok::Named(id) => {
                let sig = match id.to_string().as_str() {
                    "i64" => quote!(INT64),
                    "i32" => quote!(INT32),
                    "nint" => quote!(NATIVE_INT),
                    "f64" => quote!(FLOAT64),
                    "bool" => quote!(BOOL),
                    "object" => quote!(OBJECT),
                    "string" => quote!(STRING),
                    other => {
                        return Err(syn::Error::new(
                            id.span(),
                            format!("unsupported type token `{other}`"),
                        ))
                    }
                };
                quote!(::hao::dotnet::signature::TypeSig::#sig)
            }
            TyTok::Array(elem) => {
                let elem = elem.type_sig()?;
                quote!(::hao::dotnet::signature::TypeSig::sz_array(#elem))
            }
            TyTok::Expr(e) => quote!(#e),
            TyTok::Void => quote!(::hao::dotnet::signature::TypeSig::VOID),
        })
    }
}

impl ToTokens for TyTok {
    /// Re-emit as the original surface tokens, for forwarding the parameter list
    /// into `callchain!`/`managed_body!`.
    fn to_tokens(&self, out: &mut TokenStream) {
        match self {
            TyTok::Named(id) => id.to_tokens(out),
            TyTok::Array(elem) => out.extend(quote!([#elem])),
            TyTok::Expr(e) => out.extend(quote!({ #e })),
            TyTok::Void => out.extend(quote!(())),
        }
    }
}

/// How a method's body is written.
pub(super) enum Body {
    /// `= chain { .. }`
    Chain(TokenStream),
    /// `= managed { .. }`
    Managed(TokenStream),
    /// `= <expr>`
    Expr(Expr),
}

pub(super) struct MethodDecl {
    pub(super) unmanaged: bool,
    pub(super) name: Ident,
    pub(super) params: Vec<(Ident, TyTok)>,
    pub(super) ret: TyTok,
    pub(super) body: Body,
}

impl Parse for MethodDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // optional `#[unmanaged_callers_only]`
        let mut unmanaged = false;
        if input.peek(Token![#]) {
            input.parse::<Token![#]>()?;
            let attr;
            syn::bracketed!(attr in input);
            attr.parse::<kw::unmanaged_callers_only>()?;
            unmanaged = true;
        }
        input.parse::<Token![fn]>()?;
        let name: Ident = input.parse()?;
        let params = {
            let content;
            parenthesized!(content in input);
            let mut out = Vec::new();
            while !content.is_empty() {
                let pname: Ident = content.parse()?;
                content.parse::<Token![:]>()?;
                let pty: TyTok = content.parse()?;
                out.push((pname, pty));
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            out
        };
        input.parse::<Token![->]>()?;
        let ret: TyTok = input.parse()?;
        input.parse::<Token![=]>()?;
        let body = if input.peek(kw::chain) {
            input.parse::<kw::chain>()?;
            let inner;
            braced!(inner in input);
            Body::Chain(inner.parse()?)
        } else if input.peek(kw::managed) {
            input.parse::<kw::managed>()?;
            let inner;
            braced!(inner in input);
            Body::Managed(inner.parse()?)
        } else {
            Body::Expr(input.parse()?)
        };
        input.parse::<Token![;]>()?;
        Ok(MethodDecl {
            unmanaged,
            name,
            params,
            ret,
            body,
        })
    }
}

/// `<module> => static class "Ns".Type { methods }`.
pub struct DotnetClass {
    pub(super) module: Expr,
    pub(super) namespace: LitStr,
    pub(super) type_name: Ident,
    pub(super) methods: Vec<MethodDecl>,
}

impl Parse for DotnetClass {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let module: Expr = input.parse()?;
        input.parse::<Token![=>]>()?;
        input.parse::<Token![static]>()?;
        // `class` is not a Rust keyword — parse it as a contextual ident.
        let class_word: Ident = input.parse()?;
        if class_word != "class" {
            return Err(syn::Error::new(class_word.span(), "expected `class`"));
        }
        let namespace: LitStr = input.parse()?;
        input.parse::<Token![.]>()?;
        let type_name: Ident = input.parse()?;
        let body;
        braced!(body in input);
        let mut methods = Vec::new();
        while !body.is_empty() {
            methods.push(body.parse::<MethodDecl>()?);
        }
        Ok(DotnetClass {
            module,
            namespace,
            type_name,
            methods,
        })
    }
}
