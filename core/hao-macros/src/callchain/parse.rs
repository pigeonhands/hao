//! The `callchain!` grammar: the parsed invocation and its `syn::Parse` impls.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{braced, parenthesized, Block, Expr, Ident, LitInt, Token, Type};

use crate::managed_body::{parse_imports, Import};

mod kw {
    syn::custom_keyword!(module);
    syn::custom_keyword!(import);
    syn::custom_keyword!(imports);
    syn::custom_keyword!(methods);
    syn::custom_keyword!(consts);
    syn::custom_keyword!(params);
    syn::custom_keyword!(errors);
    syn::custom_keyword!(chain);
    syn::custom_keyword!(returns);
    syn::custom_keyword!(within);
    syn::custom_keyword!(copy);
    syn::custom_keyword!(from_class);
    syn::custom_keyword!(raw);
    syn::custom_keyword!(nint);
}

/// A chain parameter's type (`i64` or `nint`).
pub(super) enum ParamKind {
    I64,
    Nint,
}

impl Parse for ParamKind {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(kw::nint) {
            input.parse::<kw::nint>()?;
            Ok(ParamKind::Nint)
        } else {
            // only `i64` otherwise (a bare ident keyword).
            let id: Ident = input.parse()?;
            if id == "i64" {
                Ok(ParamKind::I64)
            } else {
                Err(syn::Error::new(
                    id.span(),
                    "chain param kind must be i64 or nint",
                ))
            }
        }
    }
}

impl ParamKind {
    pub(super) fn type_sig(&self) -> TokenStream {
        match self {
            ParamKind::I64 => quote!(::hao::dotnet::signature::TypeSig::INT64),
            ParamKind::Nint => quote!(::hao::dotnet::signature::TypeSig::NATIVE_INT),
        }
    }
}

/// One `chain { .. }` statement.
pub(super) enum ChainStmt {
    /// `let dst: i32 = *(base + off);` — 4-byte read, widened to i64.
    Read4 { dst: Ident, base: Ident, off: Expr },
    /// `let dst = *(base + off);` — 8-byte read.
    Read8 { dst: Ident, base: Ident, off: Expr },
    /// `let dst = f(args) [else err];`
    CallLet {
        dst: Ident,
        callee: Ident,
        args: Vec<Ident>,
        err: Option<Ident>,
    },
    /// `f(args);` — discard result.
    CallStmt { callee: Ident, args: Vec<Ident> },
    /// `raw |e| { .. }`
    Raw { binding: Ident, body: Block },
}

fn parse_args(input: ParseStream) -> syn::Result<Vec<Ident>> {
    let content;
    parenthesized!(content in input);
    let args: Punctuated<Ident, Token![,]> = content.parse_terminated(Ident::parse, Token![,])?;
    Ok(args.into_iter().collect())
}

impl Parse for ChainStmt {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(kw::raw) {
            input.parse::<kw::raw>()?;
            input.parse::<Token![|]>()?;
            let binding: Ident = input.parse()?;
            input.parse::<Token![|]>()?;
            let body: Block = input.parse()?;
            return Ok(ChainStmt::Raw { binding, body });
        }
        if input.peek(Token![let]) {
            input.parse::<Token![let]>()?;
            let dst: Ident = input.parse()?;
            let typed_i32 = input.peek(Token![:]);
            if typed_i32 {
                input.parse::<Token![:]>()?;
                let ty: Ident = input.parse()?; // only `i32` is valid
                if ty != "i32" {
                    return Err(syn::Error::new(
                        ty.span(),
                        "only `i32` load width is supported",
                    ));
                }
            }
            input.parse::<Token![=]>()?;
            if input.peek(Token![*]) {
                // *(base + off)
                input.parse::<Token![*]>()?;
                let content;
                parenthesized!(content in input);
                let base: Ident = content.parse()?;
                content.parse::<Token![+]>()?;
                let off: Expr = content.parse()?;
                input.parse::<Token![;]>()?;
                return Ok(if typed_i32 {
                    ChainStmt::Read4 { dst, base, off }
                } else {
                    ChainStmt::Read8 { dst, base, off }
                });
            }
            // let dst = f(args) [else err];
            let callee: Ident = input.parse()?;
            let args = parse_args(input)?;
            let err = if input.peek(Token![else]) {
                input.parse::<Token![else]>()?;
                Some(input.parse::<Ident>()?)
            } else {
                None
            };
            input.parse::<Token![;]>()?;
            return Ok(ChainStmt::CallLet {
                dst,
                callee,
                args,
                err,
            });
        }
        // f(args);
        let callee: Ident = input.parse()?;
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        Ok(ChainStmt::CallStmt { callee, args })
    }
}

/// The optional `returns ptr: Ty { field: local, .., ..copy(..) within .. else .. }`.
pub(super) struct Returns {
    pub(super) ptr: Ident,
    pub(super) ty: Type,
    pub(super) fields: Vec<(Ident, Ident)>,
    pub(super) tail: Option<Tail>,
}

pub(super) struct Tail {
    pub(super) src: Ident,
    pub(super) soff: Expr,
    pub(super) len: Ident,
    pub(super) cap: Ident,
    pub(super) err: Ident,
}

/// The whole `callchain!` invocation.
pub struct CallChain {
    /// A `&mut Module` to resolve `ChainImports` against (makes the expansion
    /// fallible). Mutually exclusive with a pre-built `imports:`.
    pub(super) module: Option<Expr>,
    /// A pre-built `ChainImports` expression.
    pub(super) imports: Option<Expr>,
    /// `import { type exception/callconv_cdecl/callconv_suppress_gc = <TypeName> }`
    /// overriding the default `ChainImports` types (requires `module:`).
    pub(super) import_types: Vec<Import>,
    /// Where the `import {}` block starts; `None` when there is none.
    pub(super) import_span: Option<Span>,
    pub(super) methods: Vec<(Ident, Expr)>,
    pub(super) consts: Vec<(Ident, Expr)>,
    pub(super) params: Vec<(Ident, ParamKind)>,
    pub(super) errors: Vec<(Ident, LitInt)>,
    pub(super) chain: Vec<ChainStmt>,
    pub(super) returns: Option<Returns>,
}

fn parse_named_block<T: Parse>(input: ParseStream) -> syn::Result<Vec<(Ident, T)>> {
    // `{ name : <T>, .. }` with `:`-separated pairs.
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let value: T = content.parse()?;
        out.push((name, value));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

fn parse_params(input: ParseStream) -> syn::Result<Vec<(Ident, ParamKind)>> {
    // `( name : kind, .. )`
    let content;
    parenthesized!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind: ParamKind = content.parse()?;
        out.push((name, kind));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

impl Parse for CallChain {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // Optional `@from_class params(..),` prefix used by dotnet_class! during
        // the transition (the class owns the parameter list).
        let mut params = Vec::new();
        let mut from_class = false;
        if input.peek(Token![@]) {
            input.parse::<Token![@]>()?;
            input.parse::<kw::from_class>()?;
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            input.parse::<Token![,]>()?;
            from_class = true;
        }

        // Optional `module: <&mut Module>,` — callchain resolves `ChainImports`
        // itself (fallible), instead of the caller passing a pre-built one.
        let mut module: Option<Expr> = None;
        if !from_class && input.peek(kw::module) {
            input.parse::<kw::module>()?;
            input.parse::<Token![:]>()?;
            module = Some(input.parse()?);
            input.parse::<Token![,]>()?;
        }

        // Optional `import { type <role> = <TypeName>; .. }` overriding the
        // default ChainImports types (needs a module).
        let mut import_types = Vec::new();
        let mut import_span = None;
        if input.peek(kw::import) {
            import_span = Some(input.parse::<kw::import>()?.span);
            import_types = parse_imports(input)?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        // `imports: <ChainImports>`; optional when a module is given.
        let imports = if input.peek(kw::imports) {
            let keyword = input.parse::<kw::imports>()?;
            if module.is_some() {
                return Err(syn::Error::new(
                    keyword.span,
                    "provide `imports:` or `module:` (which resolves ChainImports itself), not both",
                ));
            }
            input.parse::<Token![:]>()?;
            let e: Expr = input.parse()?;
            input.parse::<Token![,]>()?;
            Some(e)
        } else if module.is_none() {
            return Err(syn::Error::new(
                input.span(),
                "callchain! needs either `imports: <ChainImports>` or `module: <&mut Module>`",
            ));
        } else {
            None
        };

        if let (Some(import_span), false, None) = (import_span, import_types.is_empty(), &module) {
            return Err(syn::Error::new(
                import_span,
                "callchain `import {}` overrides ChainImports types and requires a `module:`",
            ));
        }

        let mut methods = Vec::new();
        if input.peek(kw::methods) {
            input.parse::<kw::methods>()?;
            methods = parse_named_block::<Expr>(input)?;
            input.parse::<Token![,]>()?;
        }
        let mut consts = Vec::new();
        if input.peek(kw::consts) {
            input.parse::<kw::consts>()?;
            consts = parse_named_block::<Expr>(input)?;
            input.parse::<Token![,]>()?;
        }
        if !from_class && input.peek(kw::params) {
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            input.parse::<Token![,]>()?;
        }

        input.parse::<kw::errors>()?;
        let errors = {
            let content;
            braced!(content in input);
            let mut out = Vec::new();
            while !content.is_empty() {
                let name: Ident = content.parse()?;
                content.parse::<Token![=]>()?;
                let code: LitInt = content.parse()?;
                out.push((name, code));
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            out
        };
        input.parse::<Token![,]>()?;

        input.parse::<kw::chain>()?;
        let chain = {
            let content;
            braced!(content in input);
            let mut out = Vec::new();
            while !content.is_empty() {
                out.push(content.parse::<ChainStmt>()?);
            }
            out
        };

        let returns = if input.peek(Token![,]) && input.peek2(kw::returns) {
            input.parse::<Token![,]>()?;
            input.parse::<kw::returns>()?;
            let ptr: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            let ty: Type = input.parse()?;
            let content;
            braced!(content in input);
            let mut fields = Vec::new();
            let mut tail = None;
            while !content.is_empty() {
                if content.peek(Token![..]) {
                    content.parse::<Token![..]>()?;
                    content.parse::<kw::copy>()?;
                    let inner;
                    parenthesized!(inner in content);
                    let src: Ident = inner.parse()?;
                    inner.parse::<Token![+]>()?;
                    let soff: Expr = inner.parse()?;
                    inner.parse::<Token![,]>()?;
                    let len: Ident = inner.parse()?;
                    content.parse::<kw::within>()?;
                    let cap: Ident = content.parse()?;
                    content.parse::<Token![else]>()?;
                    let err: Ident = content.parse()?;
                    tail = Some(Tail {
                        src,
                        soff,
                        len,
                        cap,
                        err,
                    });
                } else {
                    let field: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    let local: Ident = content.parse()?;
                    fields.push((field, local));
                }
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            Some(Returns {
                ptr,
                ty,
                fields,
                tail,
            })
        } else {
            None
        };

        // trailing comma(s).
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
        Ok(CallChain {
            module,
            imports,
            import_types,
            import_span,
            methods,
            consts,
            params,
            errors,
            chain,
            returns,
        })
    }
}
