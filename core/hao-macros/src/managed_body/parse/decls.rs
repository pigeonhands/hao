//! Declaration blocks: params, `types`, `import` and `methods` entries.

use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::{braced, parenthesized, Expr, Ident, Token};

use super::super::model::{Import, MethodDecl, TypeDecl, TypeKind};
use crate::type_token::TypeToken;

pub(super) fn parse_params(input: ParseStream) -> syn::Result<Vec<(Ident, TypeToken)>> {
    let content;
    parenthesized!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let ty: TypeToken = content.parse()?;
        out.push((name, ty));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

pub(super) fn parse_types(input: ParseStream) -> syn::Result<Vec<TypeDecl>> {
    let content;
    braced!(content in input);
    parse_type_entries(&content)
}

/// The comma-separated `Name: kind(expr)` entries (kind: `class`/`valuetype`/
/// `array` wrap a type reference; `sig` takes a ready `TypeSig`) of a `types` block, from an
/// already-opened stream (shared by the braced `types {}` and the bridge's
/// parenthesized `types(..)`).
pub(super) fn parse_type_entries(content: ParseStream) -> syn::Result<Vec<TypeDecl>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind_id: Ident = content.call(Ident::parse_any)?;
        let kind = match kind_id.to_string().as_str() {
            "class" => TypeKind::Class,
            "valuetype" => TypeKind::ValueType,
            "array" => TypeKind::Array,
            "sig" => TypeKind::Sig,
            _ => {
                return Err(syn::Error::new(
                    kind_id.span(),
                    "type kind must be class/valuetype/array/sig",
                ))
            }
        };
        let inner;
        parenthesized!(inner in content);
        let expr: Expr = inner.parse()?;
        out.push(TypeDecl { name, kind, expr });
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

/// `import { type Name [: valuetype] = <TypeName>; <kind> name = <WellKnownMethod>; .. }`
/// Parse the `{ [kind] <Method>, .. }` body of a `class` group import.
fn parse_group_methods(group: ParseStream) -> syn::Result<Vec<(Ident, Option<Ident>, syn::Path)>> {
    let mut methods = Vec::new();
    while !group.is_empty() {
        // Optional leading kind (`static` default, or `virtual`/`instance`/`ctor`):
        // a kind word not followed by `::` (which would start a path).
        let kind = {
            let fork = group.fork();
            match fork.call(Ident::parse_any) {
                Ok(k)
                    if matches!(
                        k.to_string().as_str(),
                        "static" | "virtual" | "instance" | "ctor"
                    ) && !fork.peek(Token![::]) =>
                {
                    Some(group.call(Ident::parse_any)?)
                }
                // No explicit kind → derived from the catalog.
                _ => None,
            }
        };
        let wk: syn::Path = group.parse()?;
        methods.push((last_segment(&wk)?, kind, wk));
        if group.peek(Token![,]) {
            group.parse::<Token![,]>()?;
        }
    }
    Ok(methods)
}

pub(crate) fn parse_imports(input: ParseStream) -> syn::Result<Vec<Import>> {
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        if content.peek(Token![type]) {
            content.parse::<Token![type]>()?;
            let name: Ident = content.parse()?;
            let value_type = if content.peek(Token![:]) {
                content.parse::<Token![:]>()?;
                let vt: Ident = content.call(Ident::parse_any)?;
                if vt != "valuetype" {
                    return Err(syn::Error::new(vt.span(), "expected `valuetype`"));
                }
                true
            } else {
                false
            };
            content.parse::<Token![=]>()?;
            let ty: Expr = content.parse()?;
            out.push(Import::Type {
                name,
                value_type,
                ty,
            });
        } else if content
            .fork()
            .call(Ident::parse_any)
            .map(|i| i == "valuetype")
            .unwrap_or(false)
        {
            // `valuetype <TypePath>;` — a value-type import (no methods).
            content.call(Ident::parse_any)?; // `valuetype`
            let ty: syn::Path = content.parse()?;
            out.push(Import::Type {
                name: last_segment(&ty)?,
                value_type: true,
                ty: path_to_expr(ty),
            });
        } else if content
            .fork()
            .call(Ident::parse_any)
            .map(|i| i == "class")
            .unwrap_or(false)
        {
            content.call(Ident::parse_any)?; // `class`
                                             // Generic-instance group: `class Name<Args> = <OpenPath> { methods }`.
                                             // `Name` is the Rust-side name (and group key), `<Args>` the type
                                             // arguments, `<OpenPath>` the open generic type; each method is imported
                                             // instantiated. Detected by an ident immediately followed by `<`.
            let is_generic_group = {
                let fork = content.fork();
                fork.parse::<Ident>().is_ok() && fork.peek(Token![<])
            };
            if is_generic_group {
                let type_name: Ident = content.parse()?;
                content.parse::<Token![<]>()?;
                let mut type_args = Vec::new();
                while !content.peek(Token![>]) {
                    type_args.push(content.parse()?);
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                content.parse::<Token![>]>()?;
                content.parse::<Token![=]>()?;
                let ty: syn::Path = content.parse()?;
                let group;
                braced!(group in content);
                let methods = parse_group_methods(&group)?;
                out.push(Import::Group {
                    type_name,
                    ty,
                    type_args,
                    methods,
                });
                continue;
            }
            let ty: syn::Path = content.parse()?;
            let type_name = last_segment(&ty)?;
            // `class <TypePath>;` is a bare class-type import; `class <TypePath>
            // { .. }` also imports its methods.
            if !content.peek(syn::token::Brace) {
                out.push(Import::Type {
                    name: type_name,
                    value_type: false,
                    ty: path_to_expr(ty),
                });
                if content.peek(Token![;]) {
                    content.parse::<Token![;]>()?;
                }
                continue;
            }
            let group;
            braced!(group in content);
            let methods = parse_group_methods(&group)?;
            out.push(Import::Group {
                type_name,
                ty,
                type_args: Vec::new(),
                methods,
            });
        } else {
            // An explicit call-kind keyword (`static`/`virtual`/`instance`/`ctor`,
            // not followed by `::`) → `<kind> name = <wk>`. `static` is a Rust
            // keyword, so detect it with `parse_any` before trying a path.
            let kind = {
                let fork = content.fork();
                match fork.call(Ident::parse_any) {
                    Ok(k)
                        if matches!(
                            k.to_string().as_str(),
                            "static" | "virtual" | "instance" | "ctor"
                        ) && !fork.peek(Token![::]) =>
                    {
                        Some(content.call(Ident::parse_any)?)
                    }
                    _ => None,
                }
            };
            let generic_method = {
                let fork = content.fork();
                fork.parse::<Ident>().is_ok() && fork.peek(Token![<])
            };
            if kind.is_some() || generic_method {
                let name: Ident = content.parse()?;
                let method_args = parse_method_args(&content)?;
                content.parse::<Token![=]>()?;
                let wk: Expr = content.parse()?;
                out.push(Import::Method {
                    name,
                    kind,
                    wk,
                    method_args,
                });
            } else {
                // `name = <wk>` (flat method, derived kind) or `<Path>;` (bare
                // registry import), told apart by whether an `=` follows the path.
                let path: syn::Path = content.parse()?;
                if content.peek(Token![=]) {
                    content.parse::<Token![=]>()?;
                    let wk: Expr = content.parse()?;
                    out.push(Import::Method {
                        name: last_segment(&path)?,
                        kind: None,
                        wk,
                        method_args: Vec::new(),
                    });
                } else {
                    out.push(Import::Bare {
                        name: last_segment(&path)?,
                        path,
                    });
                }
            }
        }
        if content.peek(Token![;]) {
            content.parse::<Token![;]>()?;
        }
    }
    Ok(out)
}

/// A generic method import's `<A, B>` type arguments, if present.
fn parse_method_args(input: ParseStream) -> syn::Result<Vec<TypeToken>> {
    let mut args = Vec::new();
    if input.peek(Token![<]) {
        input.parse::<Token![<]>()?;
        while !input.peek(Token![>]) {
            args.push(input.parse()?);
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        input.parse::<Token![>]>()?;
    }
    Ok(args)
}

/// A path as an expression (for a registry import of `<path>`), so a bare `class
/// <Path>;` type import reuses the `Import::Type` lowering.
pub(crate) fn path_to_expr(path: syn::Path) -> Expr {
    Expr::Path(syn::ExprPath {
        attrs: Vec::new(),
        qself: None,
        path,
    })
}

/// The last segment of a path (`Marshal` of `…::Marshal`), as the body-facing
/// name for a grouped import.
fn last_segment(path: &syn::Path) -> syn::Result<Ident> {
    path.segments
        .last()
        .map(|s| s.ident.clone())
        .ok_or_else(|| syn::Error::new_spanned(path, "expected a path with a final segment"))
}

pub(super) fn parse_methods(input: ParseStream) -> syn::Result<Vec<MethodDecl>> {
    let content;
    braced!(content in input);
    parse_method_entries(&content)
}

/// The comma-separated `name: kind expr` entries of a `methods` block, from an
/// already-opened stream (shared by the braced `methods {}` and the bridge's
/// parenthesized `methods(..)`).
pub(super) fn parse_method_entries(content: ParseStream) -> syn::Result<Vec<MethodDecl>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind: Ident = content.call(Ident::parse_any)?;
        let expr: Expr = content.parse()?;
        out.push(MethodDecl { name, kind, expr });
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}
