//! `hao-deob` — a static .NET deobfuscator built on [`hao`].
//!
//! It reads a [`hao::Module`], applies deobfuscation passes, and leaves behind a
//! cleaned module that can be written back out. Everything is static (abstract
//! interpretation + algorithm reimplementation); it never executes the target.
//!
//! The crate is split into three layers, mirroring de4dot's proven architecture:
//!
//! - [`engine`] — the protector-agnostic machinery: a mutable basic-block graph
//!   ([`engine::blocks`]) that round-trips to IL, the emulator, the control-flow,
//!   inlining and cleanup passes, and the shared module-wide [`engine::passes`]
//!   (constant/string decryption + control-flow unflattening).
//! - [`detect`] — pure-metadata fingerprint helpers shared by the protectors.
//! - [`protectors`] — one [`Deobfuscator`] per obfuscator, each driving the
//!   engine passes.
//! - [`pipeline`] — the [`Pipeline`] that selects which deobfuscators run and
//!   the [`deobfuscate`] convenience entry point.

mod error;

pub mod detect;
pub mod engine;
pub mod pipeline;
pub mod prelude;
pub mod protectors;
#[cfg(feature = "reflect")]
pub mod reflect;

pub use engine::pass::{engine_passes, Pass};
pub use engine::passes::deadcode::remove_unreachable_types;
pub use engine::passes::rename::{rename_back, SymbolMap, SymbolRename};
pub use error::{Error, Result};
pub use pipeline::{
    deobfuscate, simplify_methods, simplify_methods_with, Deobfuscator, Detection, NoProgress,
    Pipeline, Progress, ProgressEvent,
};
pub use protectors::{AgileNet, Babel, ConfuserEx, HaoObf};
