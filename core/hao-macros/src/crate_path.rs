//! The optional `crate = <path>` argument of the macros: the path the expansion
//! reaches the `hao` crate through, `::hao` when not given. The function-like
//! macros take it first (`crate = <path>,`), the derives in the attribute they
//! already read (`#[registry(crate = <path>)]`, `#[dotnet(crate = <path>)]`).
//!
//! Code generation always writes `::hao::…`. When a path is given, the
//! finished expansion is rewritten: every `::hao` path root becomes the given
//! path, and a nested invocation of one of the IL macros is handed the same
//! `crate = <path>,` so its own expansion follows.

use proc_macro2::{Group, TokenStream, TokenTree};
use quote::{quote, ToTokens};
use syn::parse::{ParseStream, Parser};
use syn::{Attribute, DeriveInput, Meta, Path, Token};

/// The IL macros, which an expansion may invoke in turn.
const IL_MACROS: [&str; 4] = ["managed_body", "il_emit", "callchain", "dotnet_class"];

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

/// Runs the derive `expand` with any `crate = <path>` taken off the item's
/// `#[<attribute>(..)]`, and points the expansion (or the error) at that path.
pub(crate) fn expand_derive_with_crate_path(
    mut input: DeriveInput,
    attribute: &str,
    expand: impl FnOnce(&DeriveInput) -> syn::Result<TokenStream>,
) -> TokenStream {
    let path = match take_crate_path(&mut input.attrs, attribute) {
        Ok(path) => path,
        Err(error) => return error.to_compile_error(),
    };
    let expansion = expand(&input).unwrap_or_else(|error| error.to_compile_error());
    match path {
        Some(path) => retarget(expansion, &path),
        None => expansion,
    }
}

/// Removes the `crate = <path>` option from the `#[<attribute>(..)]` lists in
/// `attributes`, leaving their other options.
fn take_crate_path(attributes: &mut [Attribute], attribute: &str) -> syn::Result<Option<Path>> {
    let mut crate_path = None;
    for attr in attributes {
        if !attr.path().is_ident(attribute) {
            continue;
        }
        let Meta::List(list) = &mut attr.meta else {
            continue;
        };
        let split = |options: ParseStream| split_crate_option(options, &mut crate_path);
        list.tokens = split.parse2(list.tokens.clone())?;
    }
    Ok(crate_path)
}

/// Reads a comma-separated option list, storing a `crate = <path>` option in
/// `crate_path` and returning the others as written.
fn split_crate_option(
    options: ParseStream,
    crate_path: &mut Option<Path>,
) -> syn::Result<TokenStream> {
    let mut others = TokenStream::new();
    while !options.is_empty() {
        if options.peek(Token![crate]) && options.peek2(Token![=]) {
            let keyword = options.parse::<Token![crate]>()?;
            options.parse::<Token![=]>()?;
            let path = options.call(Path::parse_mod_style)?;
            if crate_path.replace(path).is_some() {
                return Err(syn::Error::new(keyword.span, "`crate` is given twice"));
            }
            if !options.is_empty() {
                options.parse::<Token![,]>()?;
            }
            continue;
        }
        // Any other option, through its comma.
        while !options.is_empty() {
            let tree: TokenTree = options.parse()?;
            let ends_option = is_punct(Some(&tree), ',');
            others.extend([tree]);
            if ends_option {
                break;
            }
        }
    }
    Ok(others)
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

/// Whether a `::` after `before` continues a path (`a::hao`, `<T>::hao`)
/// instead of starting one. The arrows `->` and `=>` end in a `>` that closes
/// nothing, and a lifetime's name (`&'a ::hao::X`) is no path segment.
fn continues_path(before: &[TokenTree]) -> bool {
    let (last, previous) = match before {
        [.., previous, last] => (Some(last), Some(previous)),
        [last] => (Some(last), None),
        [] => (None, None),
    };
    if is_punct(last, '>') {
        return !(is_punct(previous, '-') || is_punct(previous, '='));
    }
    is_path_segment(last) && !is_punct(previous, '\'')
}

/// Rewrites every `::hao` path root in `tokens` to `path`.
fn retarget(tokens: TokenStream, path: &Path) -> TokenStream {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out: Vec<TokenTree> = Vec::with_capacity(trees.len());
    let mut index = 0;
    while index < trees.len() {
        let is_root = !continues_path(&out)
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
    fn a_root_after_an_arrow_or_a_lifetime_is_a_root() {
        let path: Path = syn::parse_quote!(my::hao);
        let rewritten = text(retarget(
            quote! {
                fn f<'a>(x: &'a ::hao::A) -> ::hao::B { match x { _ => ::hao::C } }
            },
            &path,
        ));
        assert_eq!(
            rewritten,
            "fnf<'a>(x:&'amy::hao::A)->my::hao::B{matchx{_=>my::hao::C}}"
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

    /// Whether `expansion` reaches hao through `::alias::hao` alone.
    fn is_fully_retargeted(expansion: &str) -> bool {
        expansion.contains("::alias::hao")
            && !expansion.replace("::alias::hao", "").contains("::hao")
    }

    #[test]
    fn derives_take_the_path_from_their_attribute() {
        use crate::{dotnet_object, registry};

        let expansion = text(expand_derive_with_crate_path(
            syn::parse_quote! {
                #[dotnet(name = "Game.Player", crate = ::alias::hao)]
                struct Player { health: i32 }
            },
            "dotnet",
            dotnet_object::expand,
        ));
        assert!(expansion.contains("\"Game.Player\""), "{expansion}");
        assert!(is_fully_retargeted(&expansion), "{expansion}");

        let expansion = text(expand_derive_with_crate_path(
            syn::parse_quote! {
                #[registry(crate = ::alias::hao, namespace = "Game", assembly = "Game")]
                enum GameType {
                    Player,
                    #[registry(value_type)]
                    Vector,
                }
            },
            "registry",
            |input| Ok(registry::expand_type_registry(input)),
        ));
        assert!(is_fully_retargeted(&expansion), "{expansion}");

        let expansion = text(expand_derive_with_crate_path(
            syn::parse_quote! {
                #[registry(types = GameTypes, crate = ::alias::hao)]
                enum GameNamespace {
                    #[registry(name = "Game", types = GameType)]
                    Game,
                }
            },
            "registry",
            registry::expand_namespace_registry,
        ));
        assert!(is_fully_retargeted(&expansion), "{expansion}");

        let expansion = text(expand_derive_with_crate_path(
            syn::parse_quote! {
                #[registry(on = GameType::Player, crate = ::alias::hao, type_generics(T, U))]
                enum PlayerMethod {
                    #[sig(instance "Give" ((typegeneric U), { GameType::Vector }) -> bool)]
                    Give,
                }
            },
            "registry",
            registry::expand_method_registry,
        ));
        assert!(is_fully_retargeted(&expansion), "{expansion}");

        let expansion = text(expand_derive_with_crate_path(
            syn::parse_quote! {
                #[registry(on = GameType::Player)]
                #[registry(crate = ::alias::hao)]
                enum PlayerField {
                    #[field("Health" : i32)]
                    Health,
                }
            },
            "registry",
            registry::expand_field_registry,
        ));
        assert!(is_fully_retargeted(&expansion), "{expansion}");
    }

    #[test]
    fn a_second_crate_option_is_an_error() {
        let mut attributes = vec![syn::parse_quote!(#[registry(crate = a, crate = b)])];
        assert!(take_crate_path(&mut attributes, "registry").is_err());
    }

    #[test]
    fn a_binding_class_hands_the_path_to_its_registry() {
        let expansion = text(expand_with_crate_path(
            quote! {
                crate = ::alias::hao,
                PlayerMethod on GameType::Player;
                instance get_health = "get_Health" () -> i32;
            },
            |input| Ok(crate::binding_class::expand(&syn::parse2(input)?)),
        ));
        assert!(
            expansion.contains("derive(::alias::hao::MethodRegistry)"),
            "{expansion}"
        );
        assert!(
            expansion.contains("registry(on=GameType::Player,crate=::alias::hao)"),
            "{expansion}"
        );
    }

    #[test]
    fn a_managed_body_expansion_has_no_hao_root_left() {
        let expansion = expand_with_crate_path(
            quote! {
                crate = ::alias::hao,
                module: &mut module,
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
        assert!(is_fully_retargeted(&expansion), "{expansion}");
    }
}
