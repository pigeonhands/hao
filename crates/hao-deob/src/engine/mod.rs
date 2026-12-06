//! The protector-agnostic deobfuscation engine.
//!
//! A mutable basic-block graph ([`blocks`]) over a `hao` method body plus the
//! value- and control-flow passes that operate on it: an abstract-interpretation
//! emulator ([`emul`]), control-flow simplification ([`cflow`]), pure-call
//! inlining ([`inline`]) and peephole [`cleanup`]. None of it knows about any
//! specific obfuscator — the per-protector strategies in
//! [`crate::protectors`] drive these passes.

pub mod blocks;
pub mod cflow;
pub mod cleanup;
pub mod emul;
pub mod inline;
pub mod interp;
