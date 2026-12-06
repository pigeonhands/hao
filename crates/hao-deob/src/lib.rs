//! `hao-deob` — a static .NET deobfuscator built on [`hao`].
//!
//! It reads a [`hao::Module`], applies deobfuscation passes, and leaves behind a
//! cleaned module that can be written back out. Everything is static (abstract
//! interpretation + algorithm reimplementation); it never executes the target.
//!
//! The crate is split into a protector-agnostic **engine** and per-protector
//! **strategies** (ConfuserEx first), mirroring de4dot's proven architecture.
//!
//! The engine foundation is [`blocks`]: a mutable basic-block graph over a
//! method body that round-trips to IL, on which the control-flow and
//! value-recovery passes operate.

mod error;

pub mod blocks;
pub mod cflow;
pub mod cleanup;
pub mod confuserex;
pub mod emul;
pub mod inline;
pub mod pipeline;

pub use confuserex::ConfuserEx;
pub use error::{Error, Result};
pub use pipeline::{deobfuscate, Deobfuscator};
