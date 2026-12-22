//! Everything needed to implement a new protector deobfuscator, in one glob.
//!
//! `use hao_deob::prelude::*;` brings in the [`Deobfuscator`] trait and its
//! [`Detection`] outcome, the engine passes a strategy drives (the block graph
//! [`Blocks`], the [`Emulator`], control-flow [`cflow`], [`inline`]-ing and
//! [`cleanup`]), and the `hao` IL/module types most strategies touch — so a new
//! protector module can start from a single import.
//!
//! ```
//! use hao_deob::prelude::*;
//!
//! struct Acme;
//!
//! impl Deobfuscator for Acme {
//!     fn name(&self) -> &str {
//!         "Acme"
//!     }
//!
//!     fn detect(&self, module: &Module) -> Detection {
//!         // e.g. recognize a marker type the protector leaves behind
//!         let marked = module
//!             .all_types()
//!             .iter()
//!             .any(|t| t.get().name.contains("AcmeProtect"));
//!         if marked {
//!             Detection::Certain
//!         } else {
//!             Detection::NotDetected
//!         }
//!     }
//!
//!     fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
//!         let mut changed = false;
//!         let mut simplified = 0;
//!         for method in module.all_methods() {
//!             method.edit_body(|body| {
//!                 // A body the block graph can't represent is left alone.
//!                 let Ok(mut blocks) = Blocks::from_body(body) else {
//!                     return;
//!                 };
//!                 // drive the engine passes you need:
//!                 if cflow::simplify(&mut blocks) {
//!                     *body = blocks.to_body();
//!                     changed = true;
//!                     simplified += 1;
//!                 }
//!             });
//!         }
//!         // Events outside the built-in set go out as `Custom`.
//!         progress.event(&ProgressEvent::custom(
//!             "methods-simplified",
//!             "methods whose control flow was simplified",
//!             simplified,
//!         ));
//!         Ok(changed) // the pipeline re-runs while deobfuscators report change
//!     }
//! }
//!
//! // Register it on a pipeline, alongside the built-ins or on its own:
//! let _pipeline = Pipeline::with_builtins().with(Acme);
//! ```

// The deobfuscation API: the trait you implement, the combinators you compose it
// with, how you report a match, the pipeline you register on, and the error type.
pub use crate::deobfuscators::group::{
    default_block_leaves, generic_engine, generic_engine_trusting, generic_leaves,
    simplify_methods, simplify_methods_over, simplify_methods_reporting, Group, DEFAULT_MAX_ROUNDS,
    ROUND_LIMIT_EVENT,
};
pub use crate::deobfuscators::{BlockInputs, Deobfuscator, RunOptions};
pub use crate::error::{Error, Result};
pub use crate::pipeline::{
    deobfuscate, Detection, DetectionResult, NoProgress, Pipeline, PipelineOutcome, PipelineReport,
    Progress, ProgressEvent, ProgressEventValue,
};

// The engine a strategy drives: the mutable block graph, the emulator, and the
// value/control-flow passes.
pub use crate::engine::blocks::{Block, BlockId, Blocks};
pub use crate::engine::dataflow::{self, Analysis, Lattice, State};
pub use crate::engine::emul::Emulator;
pub use crate::engine::inline::{inline_calls, CallResolver, PureMethodResolver};
pub use crate::engine::value::Value;
pub use crate::engine::{cflow, cleanup, inline, interp};

// The `hao` types most strategies read or rewrite.
pub use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};
pub use hao::Module;
