//! The protector-agnostic deobfuscation engine.
//!
//! A mutable basic-block graph ([`blocks`]) over a `hao` method body plus a
//! library of mutually-recursive algorithms that operate on it: control-flow
//! simplification ([`cflow`]) and unflattening ([`control_flow`]), pure-call
//! inlining ([`inline`]), peephole [`cleanup`], arithmetic/MBA normalization
//! ([`simplify_expr`]), local pruning ([`locals`]), constant/string decryption
//! ([`constants`]), reference-proxy inlining ([`proxies`]), whole-assembly
//! unpacking ([`compressor`]), VM devirtualization ([`vm`]) and dead-type removal
//! ([`deadcode`]). The IL evaluator it builds on — the abstract [`emul`]ator and
//! the concrete [`interp`]reter — lives in the [`hao_vm`] crate and is re-exported
//! here. None of this knows about any specific obfuscator; the
//! [`Deobfuscator`](crate::deobfuscators::Deobfuscator) units in
//! [`crate::deobfuscators`] wrap and drive these algorithms.

pub(crate) mod address_taken;
pub mod blocks;
pub mod body_versions;
pub(crate) mod callees;
pub mod cflow;
pub mod cleanup;
pub mod compressor;
pub mod constants;
pub mod control_flow;
pub mod dataflow;
pub mod deadcode;
pub mod debug_info;
pub(crate) mod evaluation_cache;
pub mod faint;
pub mod guards;
pub(crate) mod il_shape;
pub mod inline;
pub(crate) mod keystream;
pub mod locals;
pub mod module_host;
pub mod names;
pub mod proxies;
pub(crate) mod purity;
pub mod rename;
pub mod scaffolding;
pub mod simplify_expr;
pub(crate) mod type_init;
pub mod vm;

// The IL evaluator now lives in its own crate; re-export so engine passes and
// protectors keep using `crate::engine::{value, emul, interp}`.
pub use hao_vm::{emul, interp, value};
