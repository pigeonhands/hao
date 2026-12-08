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

/// `callchain!` — a `MethodBody` for an `[UnmanagedCallersOnly]` native-call
/// chain. See `hao::callchain!` for the grammar and examples.
#[proc_macro]
pub fn callchain(input: TokenStream) -> TokenStream {
    let chain = syn::parse_macro_input!(input as callchain::CallChain);
    callchain::expand(&chain).into()
}
