//! Obfuscates .NET assemblies with [`hao`], implementing common protection
//! techniques (symbol renaming, control-flow flattening, ...) as pure IL and
//! metadata transforms.
//!
//! You load a [`Module`] with hao, apply protections, and write it back out.
//! The default build depends only on hao and is fully static: every runtime
//! helper a protection needs is emitted as IL (or calls the BCL), never a
//! compiled C# shim.
//!
//! This crate is the counterpart of a hao-based deobfuscator: output is stamped
//! with a marker attribute ([`marker::MARKER_ATTRIBUTE`]) so a deobfuscator can
//! detect and reverse it.
//!
//! ```no_run
//! use hao::prelude::*;
//! use hao_obf::Obfuscator;
//!
//! let mut module = Module::from_path_no_resolve("input.dll")?;
//! Obfuscator::new().obfuscate(&mut module)?;
//! module.write_to_path("protected.dll")?;
//! # Ok::<(), hao_obf::Error>(())
//! ```
//!
//! # Scope
//!
//! So far this stamps the marker attribute and runs an (empty) protection
//! pipeline. The first protections — symbol renaming and control-flow
//! flattening, both pure IL/metadata — land next.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod blocks;
mod error;
pub mod marker;
pub mod pipeline;
pub mod protections;
pub mod rng;

pub use error::{Error, Result};

use hao::Module;
use pipeline::{Context, NoProgress, Progress, Protection};
use protections::{constants, controlflow, rename};

/// The default seed for a run (ASCII `hao_obf`). A fixed value keeps runs
/// reproducible; override it with [`Obfuscator::with_seed`].
const DEFAULT_SEED: u64 = 0x0068_616F_5F6F_6266;

/// Applies a set of protections to a [`Module`].
///
/// Build one with [`Obfuscator::new`], then call
/// [`obfuscate`](Obfuscator::obfuscate) on a loaded module. Every obfuscated
/// module is stamped with a marker attribute first.
#[derive(Debug, Clone)]
pub struct Obfuscator {
    seed: u64,
    constants: Option<constants::Constants>,
    rename: Option<rename::Rename>,
    control_flow: Option<controlflow::ControlFlow>,
}

impl Default for Obfuscator {
    fn default() -> Self {
        Self {
            seed: DEFAULT_SEED,
            constants: Some(constants::Constants::default()),
            rename: Some(rename::Rename::default()),
            control_flow: Some(controlflow::ControlFlow::default()),
        }
    }
}

impl Obfuscator {
    /// An obfuscator with the default protections.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the seed for this run's random choices.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Configures the constants (string encryption) protection.
    pub fn constants(mut self, constants: constants::Constants) -> Self {
        self.constants = Some(constants);
        self
    }

    /// Disables the constants protection.
    pub fn without_constants(mut self) -> Self {
        self.constants = None;
        self
    }

    /// Configures the rename protection (replacing the default).
    pub fn rename(mut self, rename: rename::Rename) -> Self {
        self.rename = Some(rename);
        self
    }

    /// Disables the rename protection.
    pub fn without_rename(mut self) -> Self {
        self.rename = None;
        self
    }

    /// Configures the control-flow protection (replacing the default).
    pub fn control_flow(mut self, control_flow: controlflow::ControlFlow) -> Self {
        self.control_flow = Some(control_flow);
        self
    }

    /// Disables the control-flow protection.
    pub fn without_control_flow(mut self) -> Self {
        self.control_flow = None;
        self
    }

    /// Applies the configured protections to `module` in place, silently.
    pub fn obfuscate(&self, module: &mut Module) -> Result<()> {
        self.obfuscate_with(module, &mut NoProgress)
    }

    /// Applies the configured protections to `module`, reporting progress.
    ///
    /// `progress` may be any [`Progress`] sink, including a closure
    /// `|e: &pipeline::ProgressEvent<'_>| { ... }`.
    pub fn obfuscate_with(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<()> {
        marker::mark(module)?;
        let mut cx = Context::new(module, self.seed);
        let protections = self.build_protections();
        pipeline::run_all(&mut cx, &protections, progress)
    }

    fn build_protections(&self) -> Vec<Box<dyn Protection>> {
        let mut protections: Vec<Box<dyn Protection>> = Vec::new();
        if let Some(constants) = &self.constants {
            protections.push(Box::new(constants.clone()));
        }
        if let Some(rename) = &self.rename {
            protections.push(Box::new(rename.clone()));
        }
        if let Some(control_flow) = &self.control_flow {
            protections.push(Box::new(control_flow.clone()));
        }
        protections
    }
}
