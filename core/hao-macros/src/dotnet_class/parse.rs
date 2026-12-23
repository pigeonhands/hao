//! `dotnet_class!` grammar: the parsed AST and its `syn` `Parse` impls.

use proc_macro2::{Span, TokenStream};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Expr, Ident, LitStr, Token};

use crate::type_token::TypeToken;

pub(super) mod kw {
    syn::custom_keyword!(import);
    syn::custom_keyword!(chain);
    syn::custom_keyword!(managed);
    syn::custom_keyword!(unmanaged_callers_only);
    syn::custom_keyword!(field);
    syn::custom_keyword!(prop);
    syn::custom_keyword!(ctor);
    syn::custom_keyword!(pinvoke);
    syn::custom_keyword!(out);
}

/// How a method's body is written.
pub(super) enum Body {
    /// `= chain { .. }`
    Chain(TokenStream),
    /// `= managed { .. }`
    Managed(TokenStream),
    /// `= <expr>`
    Expr(Expr),
    /// `= pinvoke("lib", "entry", <flags>)` — a bodyless P/Invoke (`extern`)
    /// method. `flags` are space-separated keywords (e.g. `unicode no_mangle
    /// winapi last_error`) mapped to [`PInvokeMapFlags`].
    PInvoke {
        /// Where the `pinvoke` keyword stands, for errors.
        keyword_span: Span,
        library: LitStr,
        entry_point: LitStr,
        flags: Vec<Ident>,
    },
}

/// Parse `[out|ref] name: ty, ..` inside already-entered parentheses. A leading
/// `out`/`ref` makes the parameter by-reference (`ty&`, the same as `&ty`).
fn parse_params(content: ParseStream) -> syn::Result<Vec<(Ident, TypeToken)>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let byref = content.peek(Token![ref]) || content.peek(kw::out);
        if byref {
            if content.peek(Token![ref]) {
                content.parse::<Token![ref]>()?;
            } else {
                content.parse::<kw::out>()?;
            }
        }
        let pname: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let mut pty: TypeToken = content.parse()?;
        if byref {
            pty = TypeToken::ByRef(Box::new(pty));
        }
        out.push((pname, pty));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

/// Parse `chain { .. }` | `managed { .. }` | `pinvoke(..)` | `<expr>` after `=`.
fn parse_body(input: ParseStream) -> syn::Result<Body> {
    if input.peek(kw::chain) {
        input.parse::<kw::chain>()?;
        let inner;
        braced!(inner in input);
        Ok(Body::Chain(inner.parse()?))
    } else if input.peek(kw::managed) {
        input.parse::<kw::managed>()?;
        let inner;
        braced!(inner in input);
        Ok(Body::Managed(inner.parse()?))
    } else if input.peek(kw::pinvoke) {
        let keyword_span = input.parse::<kw::pinvoke>()?.span;
        let args;
        parenthesized!(args in input);
        let library: LitStr = args.parse()?;
        args.parse::<Token![,]>()?;
        let entry_point: LitStr = args.parse()?;
        let mut flags = Vec::new();
        while !args.is_empty() {
            if args.peek(Token![,]) {
                args.parse::<Token![,]>()?;
            }
            if args.is_empty() {
                break;
            }
            flags.push(args.call(Ident::parse_any)?);
        }
        Ok(Body::PInvoke {
            keyword_span,
            library,
            entry_point,
            flags,
        })
    } else {
        Ok(Body::Expr(input.parse()?))
    }
}

/// `field N: ty;` — an instance (or, in a static class, static) field.
pub(super) struct FieldDecl {
    pub(super) name: Ident,
    pub(super) ty: TypeToken,
}

impl Parse for FieldDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<kw::field>()?;
        // optional `pub` (fields are public either way for now)
        if input.peek(Token![pub]) {
            input.parse::<Token![pub]>()?;
        }
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: TypeToken = input.parse()?;
        input.parse::<Token![;]>()?;
        Ok(FieldDecl { name, ty })
    }
}

/// `prop N: ty;` | `prop N: ty { get; [set;] }` — an auto-property.
pub(super) struct PropDecl {
    pub(super) name: Ident,
    pub(super) ty: TypeToken,
    /// Whether a `set` accessor is generated (false for a read-only property).
    pub(super) has_set: bool,
}

impl Parse for PropDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<kw::prop>()?;
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: TypeToken = input.parse()?;
        let has_set = if input.peek(syn::token::Brace) {
            // `{ get; [set;] }`
            let block;
            braced!(block in input);
            let get: Ident = block.parse()?;
            if get != "get" {
                return Err(syn::Error::new(get.span(), "expected `get`"));
            }
            block.parse::<Token![;]>()?;
            let mut has_set = false;
            if !block.is_empty() {
                let set: Ident = block.parse()?;
                if set != "set" {
                    return Err(syn::Error::new(set.span(), "expected `set` or `}`"));
                }
                block.parse::<Token![;]>()?;
                has_set = true;
            }
            has_set
        } else {
            // `prop N: ty;` → read/write
            input.parse::<Token![;]>()?;
            true
        };
        Ok(PropDecl { name, ty, has_set })
    }
}

/// `ctor(params) = body;` — an instance constructor (`this` is arg 0).
pub(super) struct CtorDecl {
    pub(super) params: Vec<(Ident, TypeToken)>,
    pub(super) body: Body,
}

impl Parse for CtorDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<kw::ctor>()?;
        let content;
        parenthesized!(content in input);
        let params = parse_params(&content)?;
        input.parse::<Token![=]>()?;
        let body = parse_body(input)?;
        input.parse::<Token![;]>()?;
        Ok(CtorDecl { params, body })
    }
}

pub(super) struct MethodDecl {
    pub(super) unmanaged: bool,
    /// Set when the method has a leading `self` receiver (an instance method).
    pub(super) instance: bool,
    pub(super) name: Ident,
    pub(super) params: Vec<(Ident, TypeToken)>,
    pub(super) ret: TypeToken,
    /// `Some` for a defined method (`= body`); `None` in a `bind class`, where
    /// the method is signature-only (`fn F(..) -> ret;`) and resolved, not built.
    pub(super) body: Option<Body>,
}

impl MethodDecl {
    /// Parse a method. In `bind` mode the body is omitted (sig-only, ends at `;`);
    /// otherwise a `= body` is required.
    fn parse_mode(input: ParseStream, bind: bool) -> syn::Result<Self> {
        // optional `#[unmanaged_callers_only]`
        let mut unmanaged = false;
        if input.peek(Token![#]) {
            input.parse::<Token![#]>()?;
            let attr;
            syn::bracketed!(attr in input);
            attr.parse::<kw::unmanaged_callers_only>()?;
            unmanaged = true;
        }
        // Optional `extern` marks a P/Invoke method (body is `= pinvoke(..)`);
        // it reads naturally but the body form is what drives codegen.
        if input.peek(Token![extern]) {
            input.parse::<Token![extern]>()?;
        }
        input.parse::<Token![fn]>()?;
        let name: Ident = input.parse()?;
        let content;
        parenthesized!(content in input);
        // a leading `self` marks an instance method; it is not a sig param.
        let mut instance = false;
        if content.peek(Token![self]) {
            content.parse::<Token![self]>()?;
            instance = true;
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        let params = parse_params(&content)?;
        input.parse::<Token![->]>()?;
        let ret: TypeToken = input.parse()?;
        let body = if bind {
            input.parse::<Token![;]>()?;
            None
        } else {
            input.parse::<Token![=]>()?;
            let b = parse_body(input)?;
            input.parse::<Token![;]>()?;
            Some(b)
        };
        Ok(MethodDecl {
            unmanaged,
            instance,
            name,
            params,
            ret,
            body,
        })
    }
}

/// A member of a class body.
// Every decl embeds a `syn::Expr`/`TypeToken`, so the variants are all large and of
// uneven size; this AST is built and matched once, so boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub(super) enum Item {
    Field(FieldDecl),
    Prop(PropDecl),
    Ctor(CtorDecl),
    Method(MethodDecl),
}

impl Item {
    /// Parse a member. `bind` mode has signature-only methods and disallows
    /// constructors (there's nothing to resolve a `.ctor` body to).
    fn parse_mode(input: ParseStream, bind: bool) -> syn::Result<Self> {
        if input.peek(kw::field) {
            Ok(Item::Field(input.parse()?))
        } else if input.peek(kw::prop) {
            Ok(Item::Prop(input.parse()?))
        } else if input.peek(kw::ctor) {
            if bind {
                return Err(input.error(
                    "a `ctor` is not supported in a `bind class` — declare methods, fields and props only",
                ));
            }
            Ok(Item::Ctor(input.parse()?))
        } else {
            Ok(Item::Method(MethodDecl::parse_mode(input, bind)?))
        }
    }
}

/// Either `<module> => [static] class "Ns".Type { items }` (expression form,
/// returns the `Entry<TypeDef>`), or `[static] class "Ns".Type as RustName
/// { items }` (item form: generates a `RustName` binding type with a
/// `RustName::register(module)`).
pub struct DotnetClass {
    /// `Some` in the expression form; `None` in the `as` item form (the module
    /// is then `register`'s parameter).
    pub(super) module: Option<Expr>,
    /// `static class` → abstract+sealed, all members static.
    pub(super) is_static: bool,
    /// `bind class` → resolve an existing type (sig-only members), rather than
    /// register a new one.
    pub(super) bind: bool,
    pub(super) namespace: LitStr,
    pub(super) type_name: Ident,
    /// `as RustName` → generate this binding type; `None` is the expression form.
    pub(super) rust_name: Option<Ident>,
    /// The item form's visibility (`pub class .. as RustName`), applied to the
    /// generated type and its `register`/`bind`/method functions.
    pub(super) vis: syn::Visibility,
    /// Class-level `import {}`: well-known deps imported once and shared by every
    /// method body (reuses `managed_body!`'s import grammar).
    pub(super) imports: Vec<crate::managed_body::Import>,
    pub(super) items: Vec<Item>,
}

impl Parse for DotnetClass {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // The item form starts directly with `[static] [bind] class`; the
        // expression form starts with a `<module> =>` prefix.
        let leads_item = input.peek(Token![pub])
            || input.peek(Token![static])
            || input
                .fork()
                .parse::<Ident>()
                .map(|i| i == "class" || i == "bind")
                .unwrap_or(false);
        let module = if leads_item {
            None
        } else {
            let m: Expr = input.parse()?;
            input.parse::<Token![=>]>()?;
            Some(m)
        };
        let vis: syn::Visibility = input.parse()?;
        if module.is_some() && !matches!(vis, syn::Visibility::Inherited) {
            return Err(syn::Error::new_spanned(
                &vis,
                "a visibility applies to the `as <Name>` item form only",
            ));
        }
        let is_static = input.peek(Token![static]);
        if is_static {
            input.parse::<Token![static]>()?;
        }
        // `bind`/`class` are not Rust keywords — parse them as contextual idents.
        let word: Ident = input.parse()?;
        let (bind, class_word) = if word == "bind" {
            (true, input.parse::<Ident>()?)
        } else {
            (false, word)
        };
        if class_word != "class" {
            return Err(syn::Error::new(class_word.span(), "expected `class`"));
        }
        let namespace: LitStr = input.parse()?;
        input.parse::<Token![.]>()?;
        let type_name: Ident = input.parse()?;
        let rust_name = if input.peek(Token![as]) {
            input.parse::<Token![as]>()?;
            Some(input.parse::<Ident>()?)
        } else {
            None
        };
        // `as <Name>` ⇔ no `<module> =>` prefix.
        match (&module, &rust_name) {
            (Some(_), Some(name)) => {
                return Err(syn::Error::new(
                    name.span(),
                    "`as <Name>` generates a binding type with its own \
                     `register`/`bind` methods; drop the `<module> =>` prefix",
                ))
            }
            (None, None) if !matches!(vis, syn::Visibility::Inherited) => {
                return Err(syn::Error::new(
                    type_name.span(),
                    "a visibility needs the `as <Name>` item form (it generates a binding type)",
                ))
            }
            (None, None) => {
                return Err(syn::Error::new(
                    type_name.span(),
                    "expected a `<module> =>` prefix (returns the type), or \
                     `as <Name>` after the class name (generates a binding type)",
                ))
            }
            _ => {}
        }
        let body;
        braced!(body in input);
        // Optional class-level `import { .. }` (must lead the body; a `bind class`
        // has no bodies to share with, so it is rejected).
        let mut imports = Vec::new();
        if body.peek(kw::import) {
            if bind {
                return Err(syn::Error::new(
                    body.parse::<kw::import>()?.span,
                    "`import {}` is not allowed in a `bind class` (it resolves an \
                     existing type and has no method bodies)",
                ));
            }
            body.parse::<kw::import>()?;
            imports = crate::managed_body::parse_imports(&body)?;
        }
        let mut items = Vec::new();
        while !body.is_empty() {
            items.push(Item::parse_mode(&body, bind)?);
        }
        Ok(DotnetClass {
            module,
            is_static,
            bind,
            namespace,
            type_name,
            rust_name,
            vis,
            imports,
            items,
        })
    }
}
