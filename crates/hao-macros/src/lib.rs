//! Procedural macros for authoring .NET IL with [`hao`](https://docs.rs/hao),
//! reimplementing the IL-authoring macros that were previously `macro_rules!`
//! tt-munchers in the `hao` crate.
//!
//! These are re-exported by `hao`, so call them as `hao::callchain!`,
//! `hao::managed_body!` and `hao::dotnet_class!` — not from here directly.
//!
//! The generated code refers to hao through absolute `::hao::…` paths (this
//! crate cannot depend on `hao` without a cycle), so `hao` adds
//! `extern crate self as hao;` for its own in-crate uses.

#![cfg_attr(docsrs, feature(doc_cfg))]

use proc_macro::TokenStream;

mod callchain;
mod dotnet_class;
mod dotnet_object;
mod managed_body;

/// `callchain!` — a `MethodBody` for an `[UnmanagedCallersOnly]` native-call
/// chain. See `hao::callchain!` for the grammar and examples.
#[proc_macro]
pub fn callchain(input: TokenStream) -> TokenStream {
    let chain = syn::parse_macro_input!(input as callchain::CallChain);
    callchain::expand(&chain).into()
}

/// `managed_body!` — a `MethodBody` of straight-line managed calls with typed
/// locals and imperative control flow. See `hao::managed_body!` for the grammar
/// and examples.
#[proc_macro]
pub fn managed_body(input: TokenStream) -> TokenStream {
    let body = syn::parse_macro_input!(input as managed_body::ManagedBody);
    managed_body::expand(&body).into()
}

/// `dotnet_class!` — declare a static .NET class and its methods, returning
/// `hao::error::Result<Entry<TypeDef>>`. See `hao::dotnet_class!` for the grammar
/// and examples.
#[proc_macro]
pub fn dotnet_class(input: TokenStream) -> TokenStream {
    let class = syn::parse_macro_input!(input as dotnet_class::DotnetClass);
    dotnet_class::expand(&class)
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

/// Derives [`hao::dotnet::bind::DotnetObject`] for a struct — maps it to a named
/// .NET object. `#[dotnet(name = "Ns.Type")]` sets the .NET type (default: the
/// struct name); `#[dotnet(rename = "F")]` on a field sets its .NET field name.
/// See `hao::dotnet::bind` for the interface.
#[proc_macro_derive(DotnetObject, attributes(dotnet))]
pub fn derive_dotnet_object(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    dotnet_object::expand(input)
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}
