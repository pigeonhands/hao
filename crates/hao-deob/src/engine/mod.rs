//! The protector-agnostic deobfuscation engine.
//!
//! A mutable basic-block graph ([`blocks`]) over a `hao` method body plus the
//! passes that operate on it: control-flow simplification ([`cflow`]), pure-call
//! inlining ([`inline`]) and peephole [`cleanup`]. The IL evaluator it builds on
//! — the abstract [`emul`]ator and the concrete [`interp`]reter — lives in the
//! [`hao_vm`] crate and is re-exported here. None of this knows about any
//! specific obfuscator; the per-protector strategies in [`crate::protectors`]
//! drive these passes.

pub mod blocks;
pub mod cflow;
pub mod cleanup;
pub mod dataflow;
pub mod inline;
pub mod locals;
pub mod pass;
pub mod passes;
pub mod simplify_expr;

// The IL evaluator now lives in its own crate; re-export so engine passes and
// protectors keep using `crate::engine::{value, emul, interp}`.
pub use hao_vm::{emul, interp, value};
