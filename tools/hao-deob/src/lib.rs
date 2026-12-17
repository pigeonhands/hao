//! `hao-deob` — a static .NET deobfuscator built on [`hao`].
//!
//! It reads a [`hao::Module`], applies deobfuscation passes, and leaves behind a
//! cleaned module that can be written back out. Everything is static (abstract
//! interpretation + algorithm reimplementation); it never executes the target.
//!
//! The crate is split into layers, mirroring de4dot's proven architecture:
//!
//! - [`engine`] — the protector-agnostic machinery: a mutable basic-block graph
//!   ([`engine::blocks`]) that round-trips to IL, the emulator, and the
//!   mutually-recursive IL-rewriting algorithms the deobfuscators wrap
//!   (control-flow, inlining, cleanup, decryption, unflattening, devirtualization).
//! - [`deobfuscators`] — the unified [`Deobfuscator`] model: one leaf per engine
//!   algorithm ([`deobfuscators::generic`]), the [`Group`](deobfuscators::group::Group)
//!   combinator (which owns the shared per-method block fixpoint), and the
//!   per-obfuscator composites ([`deobfuscators::protectors`]).
//! - [`detect`] — pure-metadata fingerprint helpers shared by the protectors.
//! - [`pipeline`] — the [`Pipeline`] that selects which deobfuscators run and
//!   the [`deobfuscate`] convenience entry point.

mod error;

pub mod deobfuscators;
pub mod detect;
pub mod engine;
pub mod pipeline;
pub mod prelude;
#[cfg(feature = "reflect")]
pub mod reflect;

pub use deobfuscators::group::{
    default_block_leaves, simplify_methods, simplify_methods_over, Group,
};
pub use deobfuscators::protectors::{AgileNet, Babel, ConfuserEx, HaoObf};
pub use deobfuscators::Deobfuscator;
pub use engine::deadcode::remove_unreachable_types;
pub use engine::rename::{rename_back, SymbolMap, SymbolRename};
pub use error::{Error, Result};
pub use pipeline::{
    deobfuscate, Detection, NoProgress, Pipeline, Progress, ProgressEvent, ProgressEventValue,
};
