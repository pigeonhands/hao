//! `hao-deob` — a static .NET deobfuscator built on [`hao`].
//!
//! It reads a [`hao::Module`], applies deobfuscation passes, and leaves behind a
//! cleaned module that can be written back out. Everything is static: the
//! target process is never started. Where a value has to be computed (a
//! decrypted string, a folded constant), the module's own code is run in
//! [`hao_vm`]'s interpreter under strict purity and step limits.
//!
//! ```no_run
//! use hao::Module;
//!
//! fn main() -> Result<(), hao_deob::Error> {
//!     let module = Module::from_path("Protected.dll")?;
//!     let clean = hao_deob::deobfuscate(module)?;
//!     clean.write_to_path("Clean.dll")?;
//!     Ok(())
//! }
//! ```
//!
//! [`deobfuscate`] runs every [built-in](builtins) deobfuscator that detects
//! the module, then a protector-agnostic cleanup of every method. A
//! [`Pipeline`] chooses which ones run, forces one past detection, caps the
//! work, and reports what happened:
//!
//! ```
//! use hao::prelude::*;
//! use hao_deob::{ConfuserEx, NoProgress, Pipeline};
//!
//! let module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let mut pipeline = Pipeline::new().with(ConfuserEx).max_rounds(4);
//! assert!(pipeline.detect(&module).is_empty(), "not a ConfuserEx module");
//!
//! let outcome = pipeline.run_reporting(module, &mut NoProgress);
//! assert!(outcome.error.is_none());
//! assert!(outcome.report.ran.is_empty());
//! let _clean = outcome.module;
//! ```
//!
//! To teach it a new protector, implement [`Deobfuscator`]; the [`prelude`]
//! has what a strategy needs and a worked example.
//!
//! The crate is split into layers:
//!
//! - [`engine`] — the protector-agnostic machinery: a mutable basic-block graph
//!   ([`engine::blocks`]) that round-trips to IL, the emulator, and the
//!   mutually-recursive IL-rewriting algorithms the deobfuscators wrap
//!   (control-flow, inlining, cleanup, decryption, unflattening, devirtualization).
//! - [`deobfuscators`] — the unified [`Deobfuscator`] model: one leaf per engine
//!   algorithm ([`deobfuscators::generic`]), the [`Group`]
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
    default_block_leaves, generic_engine, generic_engine_trusting, generic_leaves,
    simplify_methods, simplify_methods_over, simplify_methods_reporting, Group, DEFAULT_MAX_ROUNDS,
    DUPLICATE_MEMBER_EVENT, ROUND_LIMIT_EVENT,
};
pub use deobfuscators::protectors::{AgileNet, Babel, ConfuserEx, HaoObf, MarkerProtector};
pub use deobfuscators::{BlockInputs, Deobfuscator, RunOptions};
pub use engine::deadcode::remove_unreachable_types;
pub use engine::rename::{rename_back, SymbolMap, SymbolRename};
pub use error::{Error, Result};
pub use pipeline::{
    builtins, deobfuscate, Detection, DetectionResult, NoProgress, Pipeline, PipelineOutcome,
    PipelineReport, Progress, ProgressEvent, ProgressEventValue,
};

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
