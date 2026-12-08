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

mod codegen;
mod parse;

pub use codegen::expand;
pub use parse::DotnetClass;
