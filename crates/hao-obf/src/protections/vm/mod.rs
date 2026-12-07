//! VM virtualization: rewrite a method's CIL into custom bytecode run by an
//! embedded interpreter, so a decompiler sees only a dispatcher.
//!
//! This is the heaviest protection (large size, 10–100× runtime cost), so it is
//! **opt-in only** — registered via
//! [`add_protection_for`](crate::Obfuscator::add_protection_for) against a
//! narrow [`Scope`](crate::Scope), never part of
//! [`Obfuscator::all`](crate::Obfuscator::all) — and meant for a few hand-picked
//! methods.
//!
//! The pieces:
//! - [`isa`] — the normalized, call-free VM instruction set and its
//!   (de)serializer.
//! - [`compiler`] — a method's CIL → VM bytecode, with the `supported` gate.
//! - interpreter emission and the call stub land in sibling modules as the
//!   phases progress.

pub mod compiler;
pub mod isa;
