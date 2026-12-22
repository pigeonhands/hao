//! The optional leading `crate = <path>,` argument of the IL macros: the path
//! the expansion reaches the `hao` crate through, `::hao` when not given.
//!
//! Code generation always writes `::hao::…`. When a path is given, the
//! finished expansion is rewritten: every `::hao` path root becomes the given
//! path, and a nested invocation of one of the IL macros is handed the same
//! `crate = <path>,` so its own expansion follows.

use proc_macro2::{Group, TokenStream, TokenTree};
use quote::{quote, ToTokens};
use syn::parse::{ParseStream, Parser};
use syn::{Path, Token};

/// The macros that take a `crate = <path>,` argument.
const IL_MACROS: [&str; 3] = ["managed_body", "callchain", "dotnet_class"];

/// Runs `expand` on a macro's input with any leading `crate = <path>,` taken
/// off, and points the expansion (or the error) at that path.
pub(crate) fn expand_with_crate_path(
    input: TokenStream,
    expand: impl FnOnce(TokenStream) -> syn::Result<TokenStream>,
) -> TokenStream {
    let (path, input) = match split_crate_path.parse2(input) {
        Ok(split) => split,
        Err(error) => return error.to_compile_error(),
    };
    let expansion = expand(input).unwrap_or_else(|error| error.to_compile_error());
    match path {
        Some(path) => retarget(expansion, &path),
        None => expansion,
    }
}

/// An optional `crate = <path>,`, then the rest of the input.
fn split_crate_path(input: ParseStream) -> syn::Result<(Option<Path>, TokenStream)> {
    let path = if input.peek(Token![crate]) && input.peek2(Token![=]) {
        input.parse::<Token![crate]>()?;
        input.parse::<Token![=]>()?;
        let path = input.call(Path::parse_mod_style)?;
        input.parse::<Token![,]>()?;
        Some(path)
    } else {
        None
    };
    Ok((path, input.parse()?))
}

/// Whether `tree` is the punctuation `character`.
fn is_punct(tree: Option<&TokenTree>, character: char) -> bool {
    matches!(tree, Some(TokenTree::Punct(punct)) if punct.as_char() == character)
}

/// Whether `tree` is the identifier `name`.
fn is_ident(tree: Option<&TokenTree>, name: &str) -> bool {
    matches!(tree, Some(TokenTree::Ident(ident)) if ident == name)
}

/// Whether `tree` can be the path segment before a `::`: a name, or one of
/// the keywords that start a path. Any other keyword (`as`, `impl`, `dyn`,
/// `return`, ...) ends before a path root.
fn is_path_segment(tree: Option<&TokenTree>) -> bool {
    let Some(TokenTree::Ident(ident)) = tree else {
        return false;
    };
    let name = ident.to_string();
    matches!(
        name.as_str(),
        "crate" | "self" | "super" | "Self" | "$crate"
    ) || syn::parse_str::<syn::Ident>(&name).is_ok()
}

/// Rewrites every `::hao` path root in `tokens` to `path`.
fn retarget(tokens: TokenStream, path: &Path) -> TokenStream {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out: Vec<TokenTree> = Vec::with_capacity(trees.len());
    let mut index = 0;
    while index < trees.len() {
        // `::hao` is a path root unless it continues a path (`a::hao`,
        // `<T>::hao`).
        let continues_path = is_path_segment(out.last()) || is_punct(out.last(), '>');
        let is_root = !continues_path
            && is_punct(trees.get(index), ':')
            && is_punct(trees.get(index + 1), ':')
            && is_ident(trees.get(index + 2), "hao");
        if is_root {
            out.extend(path.to_token_stream());
            index += 3;
            // `::hao::managed_body! { .. }`: pass the path on to the nested macro.
            let nested_macro = is_punct(trees.get(index), ':')
                && is_punct(trees.get(index + 1), ':')
                && IL_MACROS
                    .iter()
                    .any(|name| is_ident(trees.get(index + 2), name))
                && is_punct(trees.get(index + 3), '!');
            if let (true, Some(TokenTree::Group(arguments))) = (nested_macro, trees.get(index + 4))
            {
                out.extend(trees[index..index + 4].iter().cloned());
                let inner = retarget(arguments.stream(), path);
                let mut group = Group::new(arguments.delimiter(), quote!(crate = #path, #inner));
                group.set_span(arguments.span());
                out.push(TokenTree::Group(group));
                index += 5;
            }
            continue;
        }
        match &trees[index] {
            TokenTree::Group(group) => {
                let mut rewritten = Group::new(group.delimiter(), retarget(group.stream(), path));
                rewritten.set_span(group.span());
                out.push(TokenTree::Group(rewritten));
            }
            other => out.push(other.clone()),
        }
        index += 1;
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(tokens: TokenStream) -> String {
        tokens.to_string().replace([' ', '\n'], "")
    }

    fn expand(input: TokenStream) -> String {
        text(expand_with_crate_path(input, |rest| {
            Ok(quote!(expanded(#rest)))
        }))
    }

    #[test]
    fn the_crate_argument_is_optional_and_taken_off_the_input() {
        assert_eq!(expand(quote!(a, b)), "expanded(a,b)");
        assert_eq!(expand(quote!(crate = ::alias::hao, a, b)), "expanded(a,b)");
    }

    #[test]
    fn hao_roots_follow_the_given_path() {
        let path: Path = syn::parse_quote!(::alias::inner);
        let rewritten = text(retarget(
            quote! {
                let x: ::hao::dotnet::il::OpCode = <T as ::hao::Trait>::f(::hao::g());
                impl ::hao::Trait for X {}
                let kept = (other::hao::x, <T>::hao, hao::y, "::hao::z");
            },
            &path,
        ));
        assert_eq!(
            rewritten,
            "letx:::alias::inner::dotnet::il::OpCode=<Tas::alias::inner::Trait>::f(::alias::inner::g());\
             impl::alias::inner::TraitforX{}\
             letkept=(other::hao::x,<T>::hao,hao::y,\"::hao::z\");"
        );
    }

    #[test]
    fn nested_il_macros_receive_the_path() {
        let path: Path = syn::parse_quote!(my::hao);
        let rewritten = text(retarget(
            quote!(let body = ::hao::managed_body! { result: (), body { raw |e| { ::hao::f(e) } } };),
            &path,
        ));
        assert_eq!(
            rewritten,
            "letbody=my::hao::managed_body!{crate=my::hao,result:(),body{raw|e|{my::hao::f(e)}}};"
        );
    }

    #[test]
    fn a_managed_body_expansion_has_no_hao_root_left() {
        let expansion = expand_with_crate_path(
            quote! {
                crate = ::alias::hao,
                params(a: i32, b: i32),
                result: i32,
                body {
                    let sum: i32 = a + b;
                    if sum > 10 { return sum; }
                    return 0;
                }
            },
            |input| {
                let body: crate::managed_body::ManagedBody = syn::parse2(input)?;
                Ok(crate::managed_body::expand(&body))
            },
        );
        let expansion = text(expansion);
        assert!(expansion.contains("::alias::hao::dotnet::il::Emitter::build"));
        assert!(
            !expansion.replace("::alias::hao", "").contains("::hao"),
            "{expansion}"
        );
    }
}
