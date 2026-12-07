//! `hao-deob` — a static .NET deobfuscator built on [`hao`].
//!
//! It reads a [`hao::Module`], applies deobfuscation passes, and leaves behind a
//! cleaned module that can be written back out. Everything is static (abstract
//! interpretation + algorithm reimplementation); it never executes the target.
//!
//! The crate is split into three layers, mirroring de4dot's proven architecture:
//!
//! - [`engine`] — the protector-agnostic machinery: a mutable basic-block graph
//!   ([`engine::blocks`]) that round-trips to IL, plus the emulator and the
//!   control-flow, inlining and cleanup passes that run over it.
//! - [`protectors`] — one [`Deobfuscator`] per obfuscator (ConfuserEx first),
//!   each driving the engine passes.
//! - [`pipeline`] — the [`Pipeline`] that selects which deobfuscators run and
//!   the [`deobfuscate`] convenience entry point.

mod error;

pub mod engine;
pub mod pipeline;
pub mod prelude;
pub mod protectors;
#[cfg(feature = "reflect")]
pub mod reflect;

pub use error::{Error, Result};
pub use pipeline::{
    deobfuscate, Deobfuscator, Detection, NoProgress, Pipeline, Progress, ProgressEvent,
};
pub use protectors::{ConfuserEx, HaoObf};
