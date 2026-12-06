//! Obfuscates .NET assemblies with [`hao`], reimplementing ConfuserEx's
//! protection algorithms as pure IL and metadata transforms.
//!
//! You load a [`Module`](hao::Module) with hao, apply protections, and write it
//! back out. The default build depends only on hao and is fully static: every
//! runtime helper a protection needs is emitted as IL (or calls the BCL), never
//! a compiled C# shim.
//!
//! This crate is the counterpart of a hao-based deobfuscator: output is stamped
//! so a deobfuscator can detect and reverse it.
//!
//! ```no_run
//! use hao::prelude::*;
//! use hao_obf::Obfuscator;
//!
//! let mut module = Module::from_path_no_resolve("input.dll")?;
//! Obfuscator::confuserex().obfuscate(&mut module)?;
//! module.write_to_path("protected.dll")?;
//! # Ok::<(), hao_obf::Error>(())
//! ```
//!
//! # Scope
//!
//! Implemented: nothing yet — this is the crate skeleton. The first protections
//! will be symbol renaming and control-flow flattening (both pure IL/metadata).

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

mod error;

pub use error::{Error, Result};

use hao::Module;

/// Applies a set of protections to a [`Module`].
///
/// Build one with a preset such as [`Obfuscator::confuserex`], then call
/// [`obfuscate`](Obfuscator::obfuscate) on a loaded module.
#[derive(Debug, Default, Clone)]
pub struct Obfuscator {
    _private: (),
}

impl Obfuscator {
    /// An obfuscator configured with the ConfuserEx-style default protections.
    pub fn confuserex() -> Self {
        Self::default()
    }

    /// Applies the configured protections to `module` in place.
    ///
    /// Currently a no-op: no protections are wired up yet.
    pub fn obfuscate(&self, module: &mut Module) -> Result<()> {
        let _ = module;
        Ok(())
    }
}
