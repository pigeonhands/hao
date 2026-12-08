//! `dotnet_class!` — parse and codegen.
//!
//! Declares a static .NET class and its methods with Rust-shaped signatures and
//! returns `hao::error::Result<Entry<TypeDef>>`. Reproduces the former
//! `macro_rules!` two-phase expansion: method bodies are bound in the caller's
//! context (so `?` propagates with the caller's error type and prebuilt-body
//! `expr`s evaluate there), then the metadata is registered inside a `Result`
//! closure. A `managed { .. }` body is built during registration so it can name
//! an earlier sibling method's `MemberToken`.
//!
//! `chain { .. }` / `managed { .. }` bodies forward into `hao::callchain!` /
//! `hao::managed_body!` via their `@from_class` entry, injecting the method's
//! own parameter list so the registered signature can't drift from the body.

use proc_macro2::TokenStream;
use quote::{quote, ToTokens};
use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Expr, Ident, LitStr, Token};

mod kw {
    syn::custom_keyword!(chain);
    syn::custom_keyword!(managed);
    syn::custom_keyword!(unmanaged_callers_only);
}

/// A Rust type token in a method signature (the `@ty` mapping).
enum TyTok {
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
    fn type_sig(&self) -> syn::Result<TokenStream> {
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
enum Body {
    /// `= chain { .. }`
    Chain(TokenStream),
    /// `= managed { .. }`
    Managed(TokenStream),
    /// `= <expr>`
    Expr(Expr),
}

struct MethodDecl {
    unmanaged: bool,
    name: Ident,
    params: Vec<(Ident, TyTok)>,
    ret: TyTok,
    body: Body,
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
    module: Expr,
    namespace: LitStr,
    type_name: Ident,
    methods: Vec<MethodDecl>,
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

/// Reconstruct `params(name: ty, ..)` for forwarding into the body macros.
fn params_section(params: &[(Ident, TyTok)]) -> TokenStream {
    let pairs = params.iter().map(|(n, t)| quote!(#n : #t));
    quote!(params(#(#pairs),*))
}

pub fn expand(class: &DotnetClass) -> syn::Result<TokenStream> {
    let module = &class.module;
    let namespace = &class.namespace;
    let type_name = class.type_name.to_string();

    // Phase 1: bind chain/expr bodies in the caller's context.
    let mut binds = TokenStream::new();
    for m in &class.methods {
        let name = &m.name;
        match &m.body {
            Body::Chain(tokens) => {
                let params = params_section(&m.params);
                binds.extend(quote! {
                    #[allow(non_snake_case)]
                    let #name = ::hao::callchain! { @from_class #params, #tokens };
                });
            }
            Body::Expr(expr) => {
                binds.extend(quote! {
                    #[allow(non_snake_case)]
                    let #name = #expr;
                });
            }
            // managed bodies are built during registration (phase 2).
            Body::Managed(_) => {}
        }
    }

    // Phase 2: register each method in declaration order.
    let mut registers = TokenStream::new();
    for m in &class.methods {
        let name = &m.name;
        let name_str = name.to_string();
        let ret = m.ret.type_sig()?;
        let param_tys = m
            .params
            .iter()
            .map(|(_, t)| t.type_sig())
            .collect::<syn::Result<Vec<_>>>()?;
        let body_expr = match &m.body {
            Body::Managed(tokens) => {
                let params = params_section(&m.params);
                quote!(::hao::managed_body! { @from_class #params, #tokens })
            }
            // chain/expr: use the phase-1 binding.
            Body::Chain(_) | Body::Expr(_) => quote!(#name),
        };
        let attr = m.unmanaged.then(|| quote! {
            __method = __method.with_attribute(__module.corlib_attribute(
                ::hao::dotnet::entries::well_known::SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute,
            )?);
        });
        registers.extend(quote! {
            #[allow(unused_mut)]
            let mut __method = ::hao::dotnet::entries::Method::public_static(
                #name_str,
                ::hao::dotnet::signature::MethodSig::new_static(
                    #ret,
                    ::std::vec![#(#param_tys),*],
                ),
            )
            .with_body(#body_expr);
            #attr
            #[allow(non_snake_case, unused_variables)]
            let #name = ::hao::dotnet::il::MemberToken::Method(__class.add_method(__method));
        });
    }

    Ok(quote! {{
        #binds
        let __module = #module;
        (move || -> ::hao::error::Result<
            ::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>,
        > {
            let __class = __module.add_static_class(#namespace, #type_name)?;
            #registers
            Ok(__class)
        })()
    }})
}
