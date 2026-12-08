//! `dotnet_class!` grammar: the parsed AST and its `syn` `Parse` impls.

use proc_macro2::TokenStream;
use quote::{quote, ToTokens};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Expr, Ident, LitStr, Token, Type};

pub(super) mod kw {
    syn::custom_keyword!(import);
    syn::custom_keyword!(chain);
    syn::custom_keyword!(managed);
    syn::custom_keyword!(unmanaged_callers_only);
    syn::custom_keyword!(field);
    syn::custom_keyword!(prop);
    syn::custom_keyword!(ctor);
}

/// A Rust type token in a method signature (the `@ty` mapping).
pub(super) enum TyTok {
    /// `i32`/`i64`/`nint`/`f64`/`bool`/`object`/`string`.
    Named(Ident),
    /// `[T]` — a single-dimension array.
    Array(Box<TyTok>),
    /// `{ expr }` — an arbitrary `TypeSig` expression.
    Expr(Expr),
    /// `bind(T)` — a Rust type `T: DotnetType`, resolved to its .NET type against
    /// the module (so a method can take a `#[derive(DotnetObject)]` value).
    Bind(Box<Type>),
    /// `register(T)` — like `bind(T)`, but registers `T`'s .NET type first if the
    /// module lacks it (via its `as`-generated `T::register`).
    Register(Box<Type>),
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
            // `bind(T)` / `register(T)` — look ahead for the keyword + `(`.
            let ahead = input.fork();
            if let Ok(id) = ahead.call(Ident::parse_any) {
                if (id == "bind" || id == "register") && ahead.peek(syn::token::Paren) {
                    let is_register = id == "register";
                    input.call(Ident::parse_any)?; // consume `bind`/`register`
                    let inner;
                    parenthesized!(inner in input);
                    let t: Box<Type> = Box::new(inner.parse()?);
                    return Ok(if is_register {
                        TyTok::Register(t)
                    } else {
                        TyTok::Bind(t)
                    });
                }
            }
            Ok(TyTok::Named(input.parse()?))
        }
    }
}

impl TyTok {
    /// The `TypeSig` this token denotes.
    pub(super) fn type_sig(&self) -> syn::Result<TokenStream> {
        Ok(match self {
            TyTok::Bind(t) => quote!(::hao::dotnet::signature::TypeSig::class(
                __module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?
            )),
            TyTok::Register(t) => quote!({
                if __module
                    .find_type_by_full_name(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
                    .is_none()
                {
                    <#t>::register(__module)?;
                }
                ::hao::dotnet::signature::TypeSig::class(
                    __module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?
                )
            }),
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
            TyTok::Bind(t) => out.extend(quote!(bind(#t))),
            TyTok::Register(t) => out.extend(quote!(register(#t))),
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

/// Parse `name: ty, ..` inside already-entered parentheses.
fn parse_params(content: ParseStream) -> syn::Result<Vec<(Ident, TyTok)>> {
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
    Ok(out)
}

/// Parse `chain { .. }` | `managed { .. }` | `<expr>` after the `=`.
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
    } else {
        Ok(Body::Expr(input.parse()?))
    }
}

/// `field N: ty;` — an instance (or, in a static class, static) field.
pub(super) struct FieldDecl {
    pub(super) name: Ident,
    pub(super) ty: TyTok,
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
        let ty: TyTok = input.parse()?;
        input.parse::<Token![;]>()?;
        Ok(FieldDecl { name, ty })
    }
}

/// `prop N: ty;` | `prop N: ty { get; [set;] }` — an auto-property.
pub(super) struct PropDecl {
    pub(super) name: Ident,
    pub(super) ty: TyTok,
    /// Whether a `set` accessor is generated (false for a read-only property).
    pub(super) has_set: bool,
}

impl Parse for PropDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<kw::prop>()?;
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: TyTok = input.parse()?;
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
    pub(super) params: Vec<(Ident, TyTok)>,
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
    pub(super) params: Vec<(Ident, TyTok)>,
    pub(super) ret: TyTok,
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
        let ret: TyTok = input.parse()?;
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
// Every decl embeds a `syn::Expr`/`TyTok`, so the variants are all large and of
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
    /// `static class` → abstract+sealed, all members static (the original form).
    pub(super) is_static: bool,
    /// `bind class` → resolve an existing type (sig-only members), rather than
    /// register a new one.
    pub(super) bind: bool,
    pub(super) namespace: LitStr,
    pub(super) type_name: Ident,
    /// `as RustName` → generate this binding type; `None` is the expression form.
    pub(super) rust_name: Option<Ident>,
    /// Class-level `import {}`: well-known deps imported once and shared by every
    /// method body (reuses `managed_body!`'s import grammar).
    pub(super) imports: Vec<crate::managed_body::Import>,
    pub(super) items: Vec<Item>,
}

impl Parse for DotnetClass {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // The item form starts directly with `[static] [bind] class`; the
        // expression form starts with a `<module> =>` prefix.
        let leads_item = input.peek(Token![static])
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
            imports,
            items,
        })
    }
}
